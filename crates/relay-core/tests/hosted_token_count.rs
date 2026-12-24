use serde_json::{Value, json};
use zenith_relay_core::{
    WireApi,
    gateway::hosted::{HostedRequestError, hosted_token_count_model, hosted_token_count_reply},
};

#[test]
fn responses_counts_complete_text_input_without_remote_state() {
    let uri = "/v1/responses/input_tokens".parse().unwrap();
    let parse = |value: &Value| {
        hosted_token_count_model(WireApi::Responses, &uri, value.to_string().as_bytes())
    };
    let text = json!({"model":"openai/fixture","input":"Hello","instructions":"Keep it short."});
    assert_eq!(parse(&text).unwrap(), "openai/fixture");

    let history = json!({
        "model":"openai/fixture","instructions":null,
        "input":[
            {"role":"user","content":[{"type":"input_text","text":"Hello"}]},
            {"id":"msg_fixture","type":"message","role":"assistant","status":"completed",
                "content":[{"type":"output_text","text":"Hi","annotations":[]}]}
        ]
    });
    assert_eq!(parse(&history).unwrap(), "openai/fixture");

    for (field, value) in [
        ("model", json!("")),
        ("instructions", json!({})),
        ("input", json!([])),
        ("stream", json!(false)),
        ("max_output_tokens", json!(16)),
        ("tools", json!([])),
        ("previous_response_id", json!("resp_fixture")),
        ("conversation", json!({"id":"conv_fixture"})),
        (
            "input",
            json!([{"type":"item_reference","id":"msg_fixture"}]),
        ),
        (
            "input",
            json!([{"role":"user","content":[{"type":"input_image","image_url":"fixture"}]}]),
        ),
    ] {
        let mut invalid = history.clone();
        invalid[field] = value;
        assert_eq!(parse(&invalid), Err(HostedRequestError::Invalid), "{field}");
    }
    let mut invalid = history;
    invalid["input"][0]["content"][0]["prompt_cache_breakpoint"] = json!({"mode":"explicit"});
    assert_eq!(parse(&invalid), Err(HostedRequestError::Invalid));
    for (uri, raw) in [
        (
            "/v1/responses",
            br#"{"model":"fixture","input":"Hi"}"#.as_slice(),
        ),
        (
            "/v1/responses/input_tokens?stream=true",
            br#"{"model":"fixture","input":"Hi"}"#,
        ),
        (
            "/v1/responses/input_tokens",
            br#"{"model":"fixture","input":"Hi","input":"Again"}"#,
        ),
    ] {
        assert_eq!(
            hosted_token_count_model(WireApi::Responses, &uri.parse().unwrap(), raw),
            Err(HostedRequestError::Invalid)
        );
    }
}

#[test]
fn claude_counts_history_and_validates_cache_markers_without_generation() {
    let uri = "/v1/messages/count_tokens".parse().unwrap();
    let valid = json!({
        "model":"claude-fixture","system":"Keep it short.","cache_control":null,
        "messages":[{"role":"user","content":"Hello"},{"role":"assistant","content":[
            {"type":"text","text":"Hi","citations":null,"cache_control":null}
        ]}]
    });
    let parse = |value: &Value| {
        hosted_token_count_model(WireApi::Messages, &uri, value.to_string().as_bytes())
    };
    assert_eq!(parse(&valid).unwrap(), "claude-fixture");
    for (name, value) in [
        ("max_tokens", json!(0)),
        ("thread", json!({"type":"create"})),
        ("tools", json!([])),
        ("cache_control", json!({"type":"ephemeral","ttl":"30m"})),
    ] {
        let mut invalid = valid.clone();
        invalid[name] = value;
        assert_eq!(parse(&invalid), Err(HostedRequestError::Invalid), "{name}");
    }
    let mut invalid = valid;
    invalid["messages"][1]["content"][0]["cache_control"] = json!({"type":"ephemeral"});
    assert_eq!(parse(&invalid).unwrap(), "claude-fixture");
    invalid["messages"][1]["content"][0]["cache_control"]["ttl"] = json!("30m");
    assert_eq!(parse(&invalid), Err(HostedRequestError::Invalid));
}

#[test]
fn gemini_counts_one_native_body_form_and_pins_the_nested_model() {
    let uri = "/v1beta/models/gemini-fixture:countTokens".parse().unwrap();
    let parse = |raw: &[u8]| hosted_token_count_model(WireApi::Gemini, &uri, raw);
    let contents = json!([{"parts":[{"text":"Hello"}]}]);
    let plain = json!({"contents":contents});
    let full = json!({"generateContentRequest":{
        "model":"models/gemini-fixture","contents":contents,
        "systemInstruction":{"parts":[{"text":"Keep it short."}]}
    }});
    for body in [&plain, &full] {
        assert_eq!(
            parse(body.to_string().as_bytes()).unwrap(),
            "gemini-fixture"
        );
    }
    let mut invalid = full.clone();
    invalid["contents"] = contents;
    assert!(parse(invalid.to_string().as_bytes()).is_err());
    for (name, value) in [
        ("model", json!("models/other")),
        ("cachedContent", json!("cachedContents/fixture")),
        ("generationConfig", json!({"maxOutputTokens":42})),
        (
            "contents",
            json!([{"parts":[{"fileData":{"fileUri":"fixture"}}]}]),
        ),
    ] {
        let mut invalid = full.clone();
        invalid["generateContentRequest"][name] = value;
        assert!(parse(invalid.to_string().as_bytes()).is_err(), "{name}");
    }
    for path in [
        "/v1beta/models/gemini-fixture:countTokens?key=fixture",
        "/v1beta/models/%2e%2e:countTokens",
    ] {
        assert!(
            hosted_token_count_model(
                WireApi::Gemini,
                &path.parse().unwrap(),
                plain.to_string().as_bytes(),
            )
            .is_err()
        );
    }
    assert!(parse(br#"{"contents":[],"contents":[{"parts":[{"text":"Hi"}]}]}"#).is_err());
}

#[test]
fn count_replies_require_a_native_nonnegative_integer() {
    for bad in [
        br#"{"totalTokens":-1}"#.as_slice(),
        br#"{"totalTokens":1.5}"#,
        br#"{"totalTokens":2147483648}"#,
        br#"{"totalTokens":1,"totalTokens":2}"#,
        br#"{"totalTokens":1,"error":{}}"#,
        br#"{"input_tokens":1}"#,
    ] {
        assert!(hosted_token_count_reply(WireApi::Gemini, bad).is_none());
    }
    assert_eq!(
        hosted_token_count_reply(
            WireApi::Gemini,
            br#"{"totalTokens":0,"debug":"not returned"}"#,
        ),
        Some(json!({"totalTokens":0}))
    );
    assert_eq!(
        hosted_token_count_reply(WireApi::Messages, br#"{"input_tokens":12}"#),
        Some(json!({"input_tokens":12}))
    );
    for raw in [
        br#"{"input_tokens":12}"#.as_slice(),
        br#"{"object":"response","input_tokens":12}"#,
        br#"{"object":"response.input_tokens","input_tokens":-1}"#,
    ] {
        assert!(hosted_token_count_reply(WireApi::Responses, raw).is_none());
    }
    assert_eq!(
        hosted_token_count_reply(
            WireApi::Responses,
            br#"{"object":"response.input_tokens","input_tokens":12,"private":"not returned"}"#,
        ),
        Some(json!({"object":"response.input_tokens","input_tokens":12}))
    );
}

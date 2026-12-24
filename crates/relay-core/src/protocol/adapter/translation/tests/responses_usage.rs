//! A Responses client (Codex) fails to parse `response.completed` unless
//! `usage` carries input, output and total together, so bridged routes must
//! deliver all three or `null`.

use super::*;
use serde_json::json;

const BRIDGED_UPSTREAMS: [WireApi; 4] = [
    WireApi::ChatCompletions,
    WireApi::Messages,
    WireApi::Gemini,
    WireApi::GeminiInteractions,
];

fn json_usage(client: WireApi, upstream: WireApi, body: &Value) -> Value {
    let completed = prepare(client, upstream, &input(client), false)
        .translate_response_bytes(&serde_json::to_vec(body).unwrap())
        .unwrap()
        .expect("converted response");
    completed.response_body()["usage"].clone()
}

fn stream_usage(upstream: WireApi, events: &[u8]) -> (Value, Value) {
    let mut bridge = prepare(
        WireApi::Responses,
        upstream,
        &input(WireApi::Responses),
        true,
    )
    .into_stream_bridge()
    .unwrap();
    bridge.push(events);
    bridge.finish();
    let body_usage = bridge.completed().expect("stream completes").response_body["usage"].clone();
    let frames = std::iter::from_fn(|| bridge.pop_output())
        .map(|frame| String::from_utf8(frame).unwrap())
        .collect::<Vec<_>>();
    let frame = frames
        .iter()
        .find(|frame| frame.contains("event: response.completed"))
        .expect("response.completed frame");
    let data = frame
        .lines()
        .find_map(|line| line.strip_prefix("data: "))
        .expect("frame data");
    let event: Value = serde_json::from_str(data).unwrap();
    (event["response"]["usage"].clone(), body_usage)
}

#[test]
fn responses_client_gets_a_derived_total_from_every_bridged_upstream() {
    for upstream in BRIDGED_UPSTREAMS {
        let usage = json_usage(WireApi::Responses, upstream, &output(upstream));
        assert_eq!(usage["output_tokens"], 2, "{upstream:?}");
        assert_eq!(usage["total_tokens"], 5, "{upstream:?}");
        assert!(usage["input_tokens"].is_u64(), "{upstream:?}");

        let (frame_usage, body_usage) = stream_usage(upstream, &sse(upstream));
        for usage in [frame_usage, body_usage] {
            assert_eq!(usage["output_tokens"], 2, "{upstream:?} stream");
            assert_eq!(usage["total_tokens"], 5, "{upstream:?} stream");
            assert!(usage["input_tokens"].is_u64(), "{upstream:?} stream");
        }
    }
}

#[test]
fn upstream_reported_total_is_kept_for_a_responses_client() {
    let chat = json!({"id":"chat_test","model":"test","choices":[{"index":0,"message":{"role":"assistant","content":"Hi"},"finish_reason":"stop"}],
        "usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":9}});
    let usage = json_usage(WireApi::Responses, WireApi::ChatCompletions, &chat);
    assert_eq!(usage["total_tokens"], 9);

    let gemini = json!({"candidates":[{"index":0,"content":{"role":"model","parts":[{"text":"Hi"}]},"finishReason":"STOP"}],
        "usageMetadata":{"promptTokenCount":3,"candidatesTokenCount":2,"totalTokenCount":11}});
    let usage = json_usage(WireApi::Responses, WireApi::Gemini, &gemini);
    assert_eq!(usage["total_tokens"], 11);
}

#[test]
fn kimi_chat_cache_alias_is_optional_bounded_and_preserves_a_measured_zero() {
    for (flat, nested, expected) in [
        (Value::Null, None, None),
        (json!(0), None, Some(0)),
        (json!(2), None, Some(2)),
        (json!(2), Some(0), Some(0)),
        (json!(4), None, None),
        (json!(-1), None, None),
        (json!("2"), None, None),
    ] {
        let mut chat = output(WireApi::ChatCompletions);
        chat["usage"] = json!({"prompt_tokens":3,"completion_tokens":2,"cached_tokens":flat});
        if let Some(count) = nested {
            chat["usage"]["prompt_tokens_details"] = json!({"cached_tokens":count});
        }
        let usage = json_usage(WireApi::Responses, WireApi::ChatCompletions, &chat);
        assert_eq!(
            usage["input_tokens_details"]["cached_tokens"].as_u64(),
            expected,
            "{chat}"
        );
    }
}

#[test]
fn deepseek_cache_hit_alias_survives_json_and_stream_conversion() {
    for standard_cached in [None, Some(0)] {
        let mut counts = json!({"prompt_tokens":100,"completion_tokens":10,"total_tokens":110,
            "prompt_cache_hit_tokens":60,"prompt_cache_miss_tokens":40});
        if let Some(cached) = standard_cached {
            counts["prompt_tokens_details"] = json!({"cached_tokens":cached});
        }
        let mut chat = output(WireApi::ChatCompletions);
        chat["usage"] = counts.clone();
        let events = [
            json!({"id":"chat_test","choices":[{"index":0,"delta":{"role":"assistant","content":"Hi"},"finish_reason":null}]}),
            json!({"id":"chat_test","choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}),
            json!({"id":"chat_test","choices":[],"usage":counts}),
        ];
        let stream = events
            .iter()
            .map(|event| format!("data: {event}\n\n"))
            .collect::<String>()
            + "data: [DONE]\n\n";
        let (frame_usage, body_usage) = stream_usage(WireApi::ChatCompletions, stream.as_bytes());
        for usage in [
            json_usage(WireApi::Responses, WireApi::ChatCompletions, &chat),
            frame_usage,
            body_usage,
        ] {
            assert_eq!(usage["input_tokens"], 100);
            assert_eq!(
                usage["input_tokens_details"]["cached_tokens"],
                standard_cached.unwrap_or(60)
            );
            assert_eq!(usage["output_tokens"], 10);
            assert_eq!(usage["total_tokens"], 110);
        }
    }
}

#[test]
fn protocol_matrix_messages_thinking_is_a_known_subset_not_extra_output() {
    for (output, thinking, expected) in [
        (Some(7), Some(2), Some(2)),
        (Some(7), Some(0), Some(0)),
        (Some(0), Some(0), Some(0)),
        (Some(7), None, None),
        (None, Some(2), None),
        (Some(1), Some(2), None),
    ] {
        let mut reply = super::output(WireApi::Responses);
        reply["usage"] = json!({
            "input_tokens":13, "output_tokens":output,
            "input_tokens_details":{"cached_tokens":4,"cache_write_tokens":3},
            "output_tokens_details":{"reasoning_tokens":thinking}
        });
        let usage = json_usage(WireApi::Messages, WireApi::Responses, &reply);
        assert_eq!(usage["input_tokens"], 6);
        assert_eq!(usage["cache_read_input_tokens"], 4);
        assert_eq!(usage["cache_creation_input_tokens"], 3);
        assert_eq!(usage["output_tokens"].as_u64(), output);
        assert_eq!(
            usage.get("output_tokens_details").cloned(),
            expected.map(|count| json!({"thinking_tokens":count}))
        );
        assert!(!usage.as_object().unwrap().contains_key("total_tokens"));
    }
}

#[test]
fn protocol_matrix_google_totals_require_complete_non_overflowing_messages_usage() {
    for (counts, total) in [
        (
            json!({"input_tokens":5,"output_tokens":7,"cache_read_input_tokens":5,
            "cache_creation_input_tokens":3,"output_tokens_details":{"thinking_tokens":2}}),
            Some(20),
        ),
        (
            json!({"input_tokens":5,"output_tokens":7,"total_tokens":17}),
            Some(17),
        ),
        (json!({"input_tokens":0,"output_tokens":0}), Some(0)),
        (json!({"input_tokens":5}), None),
        (json!({"output_tokens":7,"cache_read_input_tokens":5}), None),
        (json!({"input_tokens":u64::MAX,"output_tokens":1}), None),
        (
            json!({"input_tokens":u64::MAX,"cache_read_input_tokens":1,"output_tokens":0}),
            None,
        ),
    ] {
        let mut body = output(WireApi::Messages);
        body["usage"] = counts;
        let observed = response::usage(WireApi::Messages, &body);
        for (client, field) in [
            (WireApi::Gemini, "totalTokenCount"),
            (WireApi::GeminiInteractions, "total_tokens"),
        ] {
            let usage = response::usage_value(client, &observed);
            assert_eq!(usage.get(field).cloned(), total.map(Value::from), "{body}");
        }
    }
}

#[test]
fn messages_total_counts_cache_reads_and_writes_like_the_gateway() {
    let messages = json!({"id":"msg_test","type":"message","role":"assistant","model":"test","content":[{"type":"text","text":"Hi"}],"stop_reason":"end_turn",
        "usage":{"input_tokens":3,"output_tokens":2,"cache_read_input_tokens":10,"cache_creation_input_tokens":5}});
    let usage = json_usage(WireApi::Responses, WireApi::Messages, &messages);
    assert_eq!(usage["total_tokens"], 20);
}

#[test]
fn deepseek_messages_preserves_thinking_counts_in_json_and_sse() {
    let upstream = WireApi::Messages;
    let initial_usage = json!({"input_tokens":40,"cache_read_input_tokens":60,
        "cache_creation_input_tokens":0,"output_tokens":0});
    let final_usage = json!({"input_tokens":null,"cache_read_input_tokens":null,
        "output_tokens":10,"output_tokens_details":{"thinking_tokens":7}});
    let mut message = output(upstream);
    message["usage"] = json!({"input_tokens":40,"cache_read_input_tokens":60,
        "cache_creation_input_tokens":0,"output_tokens":10,"output_tokens_details":{"thinking_tokens":7}});

    let mut stream = Vec::new();
    for event in [
        json!({"type":"message_start","message":{"id":"msg_test","type":"message","role":"assistant","model":"test","content":[],"usage":initial_usage}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":"Hi"}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":final_usage}),
        json!({"type":"message_stop","usage":null}),
    ] {
        crate::protocol::sse::append_json_event(&mut stream, event["type"].as_str(), &event);
    }
    let (frame, buffered) = stream_usage(upstream, &stream);
    for usage in [
        json_usage(WireApi::Responses, upstream, &message),
        frame,
        buffered,
    ] {
        assert_eq!(usage["input_tokens"], 100);
        assert_eq!(usage["input_tokens_details"]["cached_tokens"], 60);
        assert_eq!(usage["output_tokens"], 10);
        assert_eq!(usage["output_tokens_details"]["reasoning_tokens"], 7);
        assert_eq!(usage["total_tokens"], 110);
    }
    let chat = json_usage(WireApi::ChatCompletions, upstream, &message);
    assert_eq!(chat["prompt_tokens_details"]["cached_tokens"], 60);
    assert_eq!(chat["completion_tokens"], 10);
    assert_eq!(chat["completion_tokens_details"]["reasoning_tokens"], 7);
    assert_eq!(chat["total_tokens"], 110);
}

#[test]
fn gemini_total_includes_thought_tokens() {
    let gemini = json!({"candidates":[{"index":0,"content":{"role":"model","parts":[{"text":"Hi"}]},"finishReason":"STOP"}],
        "usageMetadata":{"promptTokenCount":6,"candidatesTokenCount":2,"thoughtsTokenCount":4}});
    let usage = json_usage(WireApi::Responses, WireApi::Gemini, &gemini);
    assert_eq!(usage["total_tokens"], 12);
}

#[test]
fn overflowed_native_usage_is_null_for_a_responses_client() {
    let mut messages = output(WireApi::Messages);
    messages["usage"] = json!({
        "input_tokens":u64::MAX,"cache_read_input_tokens":1,"output_tokens":2
    });
    let mut gemini = output(WireApi::Gemini);
    gemini["usageMetadata"] = json!({
        "promptTokenCount":3,"candidatesTokenCount":u64::MAX,"thoughtsTokenCount":1
    });
    for (upstream, body) in [(WireApi::Messages, messages), (WireApi::Gemini, gemini)] {
        assert!(json_usage(WireApi::Responses, upstream, &body).is_null());
    }
}

#[test]
fn absent_or_partial_usage_is_null_for_a_responses_client() {
    let chat = |usage: Value| {
        let mut body = output(WireApi::ChatCompletions);
        match usage {
            Value::Null => {
                body.as_object_mut().unwrap().remove("usage");
            }
            usage => body["usage"] = usage,
        }
        body
    };
    for usage in [Value::Null, json!({"completion_tokens":7})] {
        let body = chat(usage);
        assert!(json_usage(WireApi::Responses, WireApi::ChatCompletions, &body).is_null());
    }

    let messages =
        json!({"id":"msg_test","stop_reason":"end_turn","content":[{"type":"text","text":"Hi"}]});
    assert!(json_usage(WireApi::Responses, WireApi::Messages, &messages).is_null());

    let gemini = json!({"candidates":[{"index":0,"content":{"role":"model","parts":[{"text":"Hi"}]},"finishReason":"STOP"}],
        "usageMetadata":{"promptTokenCount":3}});
    assert!(json_usage(WireApi::Responses, WireApi::Gemini, &gemini).is_null());
}

#[test]
fn chat_needs_a_total_but_messages_does_not() {
    let usage = json_usage(
        WireApi::ChatCompletions,
        WireApi::Messages,
        &output(WireApi::Messages),
    );
    assert_eq!(usage["prompt_tokens"], 3);
    assert_eq!(usage["total_tokens"], 5);

    let usage = json_usage(
        WireApi::Messages,
        WireApi::ChatCompletions,
        &output(WireApi::ChatCompletions),
    );
    assert_eq!(usage["output_tokens"], 2);
    assert!(usage.get("total_tokens").is_none());
}

#[test]
fn chat_usage_does_not_invent_missing_or_overflowed_totals() {
    for (reported, total) in [
        (json!({"input_tokens":7}), Value::Null),
        (
            json!({"input_tokens":u64::MAX,"output_tokens":1}),
            Value::Null,
        ),
        (
            json!({"input_tokens":3,"output_tokens":2,"total_tokens":6}),
            json!(6),
        ),
    ] {
        let mut body = output(WireApi::Responses);
        body["usage"] = reported;
        let usage = json_usage(WireApi::ChatCompletions, WireApi::Responses, &body);
        assert_eq!(usage["total_tokens"], total);
        if total.is_null() {
            assert!(usage.is_null());
        }
    }
}

#[test]
fn messages_cache_writes_and_lifetimes_survive_generic_openai_conversion() {
    let creation = json!({"ephemeral_5m_input_tokens":2,"ephemeral_1h_input_tokens":3});
    let body = json!({"id":"msg_synthetic","stop_reason":"end_turn","content":[{"type":"text","text":"answer"}],
        "usage":{"input_tokens":3,"output_tokens":2,"cache_read_input_tokens":10,
            "cache_creation_input_tokens":5,"cache_creation":creation}});
    for client in [WireApi::Responses, WireApi::ChatCompletions] {
        // Exercise usage projection for both Responses and Chat Completions clients.
        let decoded = response::decode(WireApi::Messages, &body, "seed").unwrap();
        let encoded =
            response::encode(client, &decoded, "test", &Default::default(), None).unwrap();
        let field = if client == WireApi::Responses {
            "input_tokens_details"
        } else {
            "prompt_tokens_details"
        };
        assert_eq!(encoded["usage"][field]["cached_tokens"], 10);
        assert_eq!(encoded["usage"][field]["cache_write_tokens"], 5);
        assert_eq!(encoded["usage"][field]["cache_creation"], creation);
        let roundtrip = response::decode(client, &encoded, "seed").unwrap();
        assert_eq!(roundtrip.usage.input, Some(18));
        assert_eq!(roundtrip.usage.cache_write, Some(5));
        assert_eq!(roundtrip.usage.cache_write_5m, Some(2));
        assert_eq!(roundtrip.usage.cache_write_1h, Some(3));
    }
}

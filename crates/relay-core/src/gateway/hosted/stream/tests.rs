use super::*;
use serde_json::json;

const CREATED: &[u8] = b"data: {\"type\":\"response.created\",\"sequence_number\":0,\
    \"response\":{\"id\":\"resp_fixture\",\"model\":\"fixture\",\"status\":\"in_progress\"}}\r\n\r\n";

fn responses() -> ProtocolEvents {
    ProtocolEvents::Responses(Events::new("fixture".into()))
}

#[test]
fn setup_is_observation_only_and_cannot_restart_after_output_or_a_tool() {
    let at = Instant::now();
    for next in [
        json!({"type":"response.output_text.delta","delta":"x"}),
        json!({"type":"response.output_item.added","item":{"type":"function_call"}}),
        json!({"type":"response.in_progress","response":{"id":"resp_fixture","model":"fixture",
            "status":"in_progress","usage":{"output_tokens":1}}}),
    ] {
        let mut events = Events::new("fixture".into());
        let progress =
            json!({"response":{"id":"resp_fixture","model":"fixture","status":"in_progress"}});
        assert!(!events.setup_only());
        events
            .observe_event("response.created", &progress, at)
            .unwrap();
        events
            .observe_event("response.in_progress", &progress, at)
            .unwrap();
        assert!(events.setup_only());
        events
            .observe_event(next["type"].as_str().unwrap(), &next, at)
            .unwrap();
        events
            .observe_event("response.in_progress", &progress, at)
            .unwrap();
        assert!(!events.setup_only());
    }
}

fn observe(
    events: &mut ProtocolEvents,
    frame: impl Into<Bytes>,
    at: Instant,
) -> Result<HostedStreamObservation, HostedExecutionError> {
    events
        .observe(frame.into(), at)
        .map(|frame| frame.observation)
}

#[test]
fn native_messages_overload_keeps_its_protocol_specific_error() {
    let frame = b"event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Busy\"}}\n\n";
    let mut messages = ProtocolEvents::Messages(native::Messages::default());
    let at = Instant::now();
    assert_eq!(
        observe(&mut messages, &frame[..], at),
        Err(HostedExecutionError::OutcomeUnknown(
            HostedUnknown::MessagesOverloaded
        ))
    );
    assert_eq!(
        observe(&mut responses(), &frame[..], at),
        Err(HostedExecutionError::OutcomeUnknown(
            HostedUnknown::ServiceIssue(crate::gateway::hosted::HostedServiceIssue::Busy)
        ))
    );
}

#[test]
fn structured_refusals_keep_the_stream_outcome_unknown() {
    use crate::gateway::hosted::HostedServiceIssue;
    let at = Instant::now();
    for (mut events, payload, expected) in [
        (
            responses(),
            json!({"type":"error","code":"api_key_spend_limit_exceeded"}),
            HostedServiceIssue::Budget,
        ),
        (
            ProtocolEvents::Chat(text_modes::Chat::default()),
            json!({"error":{"code":"rate_limit_exceeded"}}),
            HostedServiceIssue::Limit,
        ),
        (
            responses(),
            json!({"type":"error","status":429,"error":{
                "code":"future_quota_hint","message":"invalid_api_key or insufficient balance"
            }}),
            HostedServiceIssue::Limit,
        ),
        (
            responses(),
            json!({"type":"error","status":429,"error":{"code":"server_is_overloaded"}}),
            HostedServiceIssue::Busy,
        ),
        (
            responses(),
            json!({"type":"error","status":429,"error":{"code":null,"type":"insufficient_quota"}}),
            HostedServiceIssue::Quota,
        ),
        (
            ProtocolEvents::Interactions(text_modes::Interactions::default()),
            json!({"event_type":"error","error":{"code":"quota_exceeded"}}),
            HostedServiceIssue::Quota,
        ),
        (
            ProtocolEvents::Messages(native::Messages::default()),
            json!({"type":"error","error":{"type":"rate_limit_error",
                "details":{"error_code":"enforced_spend_limit_reached"}}}),
            HostedServiceIssue::Budget,
        ),
        (
            ProtocolEvents::Messages(native::Messages::default()),
            json!({"type":"error","error":{"type":"timeout_error","message":"overloaded"}}),
            HostedServiceIssue::Timeout,
        ),
        (
            ProtocolEvents::Messages(native::Messages::default()),
            json!({"type":"error","status":200,"error":{"type":"timeout_error"}}),
            HostedServiceIssue::Timeout,
        ),
        (
            ProtocolEvents::Gemini(native::Gemini::default()),
            json!({"error":{"code":504,"status":"DEADLINE_EXCEEDED"}}),
            HostedServiceIssue::Timeout,
        ),
        (
            ProtocolEvents::Gemini(native::Gemini::default()),
            json!({"status":200,"error":{"code":504,"status":"DEADLINE_EXCEEDED"}}),
            HostedServiceIssue::Timeout,
        ),
        (
            ProtocolEvents::Interactions(text_modes::Interactions::default()),
            json!({"event_type":"error","error":{"code":"deadline_exceeded"}}),
            HostedServiceIssue::Timeout,
        ),
        (
            ProtocolEvents::Gemini(native::Gemini::default()),
            json!({"error":{"code":429,"status":"RESOURCE_EXHAUSTED","details":[
                {"@type":"type.googleapis.com/google.rpc.QuotaFailure",
                 "violations":[{"quotaId":"GenerateRequestsPerDayPerProjectPerModel-FreeTier"}]}
            ]}}),
            HostedServiceIssue::Daily,
        ),
    ] {
        assert_eq!(
            observe(&mut events, format!("data: {payload}\n\n"), at),
            Err(HostedExecutionError::OutcomeUnknown(
                HostedUnknown::ServiceIssue(expected)
            ))
        );
    }
}

#[test]
fn failed_response_keeps_its_terminal_usage_and_service_issue() {
    let mut events = responses();
    let at = Instant::now();
    observe(&mut events, CREATED, at).unwrap();
    let data = json!({"type":"response.failed","response":{
        "id":"resp_fixture","model":"fixture","status":"failed","output":[],
        "error":{"code":"project_spend_limit_exceeded"},
        "usage":{"input_tokens":8,"output_tokens":2}
    }});
    let frame = events
        .observe(format!("data: {data}\n\n").into(), at)
        .unwrap();
    assert_eq!(
        frame.failure_issue(),
        Some(crate::gateway::hosted::HostedServiceIssue::Budget)
    );
    let HostedStreamObservation::Terminal { kind, usage, .. } = frame.observation else {
        panic!("failed response did not settle");
    };
    assert_eq!(kind, HostedTerminalKind::Failed);
    assert_eq!(usage.counts[0], Some(8));
}

#[test]
fn native_streams_share_strict_sse_payload_validation() {
    let at = Instant::now();
    for mut events in [
        responses(),
        ProtocolEvents::Messages(native::Messages::default()),
        ProtocolEvents::Gemini(native::Gemini::default()),
    ] {
        assert_eq!(
            observe(&mut events, b": keepalive\r\n\r\n".as_slice(), at),
            Ok(HostedStreamObservation::None)
        );
        for frame in [
            b": \xff\r\n\r\n".as_slice(),
            b"data: [DONE]\n\n".as_slice(),
            b"data: {\"type\":\"first\",\"type\":\"second\"}\n\n".as_slice(),
        ] {
            assert_eq!(observe(&mut events, frame, at), Err(INVALID_RESPONSE));
        }
    }
}

#[test]
fn native_sse_uses_the_last_label_and_keeps_gemini_data_only() {
    let at = Instant::now();
    for (new_events, label, data) in [
        (
            responses as fn() -> ProtocolEvents,
            "response.created",
            CREATED,
        ),
        (
            || ProtocolEvents::Messages(native::Messages::default()),
            "ping",
            b"data: {\"type\":\"ping\"}\n\n",
        ),
        (
            || ProtocolEvents::Gemini(native::Gemini::default()),
            "message",
            b"data: {\"candidates\":[]}\n\n",
        ),
    ] {
        for (prefix, expected) in [
            (String::new(), true),
            (format!("event: {label}\r\n"), true),
            (format!("event: other\r\nevent: {label}\r\n"), true),
            ("event: other\r\nevent\r\n".into(), true),
            ("event: other\r\n".into(), false),
            (format!("event:  {label}\r\n"), false),
        ] {
            let frame = [prefix.as_bytes(), data].concat();
            assert_eq!(
                observe(&mut new_events(), frame, at),
                if expected {
                    Ok(HostedStreamObservation::None)
                } else {
                    Err(INVALID_RESPONSE)
                },
                "protocol label {label}, frame prefix {prefix:?}"
            );
        }
    }
    for mut events in [
        responses(),
        ProtocolEvents::Messages(native::Messages::default()),
    ] {
        assert_eq!(
            observe(&mut events, b"data: {\"candidates\":[]}\n\n".as_slice(), at),
            Err(INVALID_RESPONSE)
        );
    }
}

#[test]
fn gemini_sse_tracks_answer_text_before_the_stop_frame() {
    let at = Instant::now();
    for (part, text_delta) in [
        (json!({"text":"Fixture thought","thought":true}), false),
        (json!({"text":" \n"}), false),
        (json!({"text":"OK"}), true),
    ] {
        let mut events = ProtocolEvents::Gemini(native::Gemini::default());
        let chunk = json!({"candidates":[{"content":{"parts":[part]}}]});
        assert_eq!(
            observe(&mut events, format!("data: {chunk}\n\n"), at),
            Ok(HostedStreamObservation::None)
        );
        observe(
            &mut events,
            "data: {\"candidates\":[{\"finishReason\":\"STOP\"}]}\n\n",
            at,
        )
        .unwrap();
        let ProtocolEvents::Gemini(mut gemini) = events else {
            unreachable!()
        };
        assert!(gemini.finished());
        assert_eq!(
            gemini.finish().unwrap().observation,
            HostedStreamObservation::Terminal {
                kind: HostedTerminalKind::Completed,
                usage: HostedUsage::default(),
                text_delta,
                generation: None,
            }
        );
    }
}

#[test]
fn responses_frames_keep_wire_bytes_and_the_validated_event() {
    let at = Instant::now();
    let mut events = responses();
    let comment = Bytes::from_static(b": keepalive\r\n\r\n");
    let frame = events.observe(comment.clone(), at).unwrap();
    assert_eq!(frame.bytes, comment);
    assert!(frame.responses_event.is_none());

    events.observe(Bytes::from_static(CREATED), at).unwrap();
    let bytes = Bytes::from_static(
        b"event: response.fixture.extra\r\nid: fixture\r\n\
          data: {\"type\":\"response.fixture.extra\",\r\n\
          data: \"detail\":123456789012345678901234567890}\r\n\r\n",
    );
    let frame = events.observe(bytes.clone(), at).unwrap();
    assert_eq!(frame.bytes, bytes);
    assert_eq!(frame.observation, HostedStreamObservation::None);
    let event = frame.responses_event.unwrap();
    assert_eq!(event["type"], "response.fixture.extra");
    assert_eq!(
        event["detail"].to_string(),
        "123456789012345678901234567890"
    );
}

#[test]
fn frames_preserve_bytes_across_every_split_including_utf8_and_crlf() {
    let input = [
        b": fixture\r\nid: sample\r\nretry: 500\r\n\r\n".as_slice(),
        CREATED,
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"✓\"}\r\n\r\n".as_bytes(),
    ]
    .concat();
    for size in 1..=input.len() {
        let mut frames = Frames::default();
        let mut bytes = Vec::new();
        let mut events = responses();
        for chunk in input.chunks(size) {
            frames.chunk = Bytes::copy_from_slice(chunk);
            while !frames.chunk.is_empty() {
                if let Some(frame) = frames.take().unwrap() {
                    let frame = events.observe(frame, Instant::now()).unwrap();
                    bytes.extend_from_slice(&frame.bytes);
                }
            }
        }
        assert_eq!(bytes, input, "fragment size {size}");
        let ProtocolEvents::Responses(events) = events else {
            unreachable!()
        };
        assert!(events.text_delta);
        assert_eq!(events.sequence, 2);
    }
}

#[test]
fn limits_apply_to_unterminated_events_and_the_cumulative_wire_bytes() {
    let mut frame = Frames {
        chunk: Bytes::from(vec![b'a'; MAX_EVENT + 1]),
        ..Frames::default()
    };
    assert_eq!(
        frame.take().unwrap_err(),
        HostedExecutionError::OutcomeUnknown(HostedUnknown::ResponseLimit)
    );
    assert_eq!(frame.pending.len(), MAX_EVENT);

    let mut stream = Frames {
        chunk: Bytes::from_static(b": ok\r\r: extra\r\r"),
        used: MAX_STREAM - 6,
        ..Frames::default()
    };
    assert_eq!(stream.take().unwrap().unwrap(), ": ok\r\r");
    assert_eq!(stream.used, MAX_STREAM);
    assert_eq!(
        stream.take().unwrap_err(),
        HostedExecutionError::OutcomeUnknown(HostedUnknown::ResponseLimit)
    );
}

#[test]
fn terminal_binds_to_the_created_response_and_its_own_status() {
    let mut events = responses();
    let at = Instant::now();
    observe(&mut events, CREATED, at).unwrap();
    let end = json!({
        "type": "response.completed",
        "sequence_number": 42,
        "response": {"id":"resp_fixture", "model":"fixture", "status":"completed", "output":[]}
    });
    let observe = |events: &mut ProtocolEvents, value: &Value| {
        observe(events, format!("data: {value}\n\n"), at)
    };
    for (field, wrong) in [
        ("id", json!("resp_other")),
        ("model", json!("other-model")),
        ("status", json!("incomplete")),
        ("output", Value::Null),
        ("error", json!({"message":"synthetic"})),
    ] {
        let mut bad = end.clone();
        bad["response"][field] = wrong;
        assert_eq!(observe(&mut events, &bad), Err(INVALID_RESPONSE));
    }
    assert_eq!(
        observe(&mut events, &end),
        Ok(HostedStreamObservation::Terminal {
            kind: HostedTerminalKind::Completed,
            usage: HostedUsage::default(),
            text_delta: false,
            generation: None,
        })
    );
    let ProtocolEvents::Responses(events) = events else {
        unreachable!()
    };
    assert_eq!(events.sequence, 43);
}

#[test]
fn generation_uses_paced_text_and_matching_final_usage_only() {
    let at = Instant::now();
    let created = parse_sse_data(CREATED).unwrap().unwrap();
    let end = json!({
        "type": "response.completed",
        "response": {
            "id": "resp_fixture", "model": "fixture", "status": "completed",
            "usage": {"input_tokens": 9, "output_tokens": 14, "output_tokens_details": {"reasoning_tokens": 3}},
            "output": [
                {"type": "reasoning"},
                {"id": "msg_fixture", "type": "message", "role": "assistant", "status": "completed",
                    "content": [{"type": "output_text", "text": "First second."}]},
            ]
        }
    });
    let delta = |text: &str| {
        json!({"type":"response.output_text.delta","item_id":"msg_fixture",
        "output_index":1,"content_index":0,"delta":text})
    };
    for (case, spread) in [
        ("paced", 250),
        ("speed limit", 10),
        ("above speed limit", 9),
        ("longest window", 30_000),
        ("too long", 30_001),
        ("same chunk", 0),
        ("burst", 1),
        ("late text", 250),
        ("missing reasoning", 250),
        ("tool", 250),
        ("bad binding", 250),
        ("incomplete", 250),
        ("relay pause", 250),
        ("coalesced metadata pause", 250),
    ] {
        let mut events = Events::new("fixture".into());
        let mut end = end.clone();
        let mut second = delta("second.");
        match case {
            "late text" => {
                end["response"]["output"][1]["content"][0]["text"] = json!("First second. Extra")
            }
            "missing reasoning" => end["response"]["usage"]["output_tokens_details"] = Value::Null,
            "tool" => end["response"]["output"]
                .as_array_mut()
                .unwrap()
                .push(json!({"type":"function_call"})),
            "bad binding" => second["item_id"] = json!("other"),
            "incomplete" => {
                end["type"] = json!("response.incomplete");
                end["response"]["status"] = json!("incomplete");
                end["response"]["incomplete_details"] = json!({"reason":"max_output_tokens"});
            }
            _ => {}
        }
        events
            .observe_event("response.created", &created, at)
            .unwrap();
        let first_chunk = at + Duration::from_millis(100);
        events
            .generation
            .mark_read_pause(if case == "coalesced metadata pause" {
                first_chunk
            } else {
                at
            });
        for (value, offset) in [(delta("First "), 100), (second, 100 + spread)] {
            let arrived = at + Duration::from_millis(offset);
            if case == "relay pause" && offset > 100 {
                events.generation.mark_read_pause(arrived);
            }
            events
                .observe_event("response.output_text.delta", &value, arrived)
                .unwrap();
            if case == "relay pause" && offset == 100 {
                events.generation.mark_read_pause(first_chunk);
            }
        }
        events
            .generation
            .mark_read_pause(first_chunk + Duration::from_millis(spread)); // progress after the last text
        let observed = events
            .observe_event(
                end["type"].as_str().unwrap(),
                &end,
                first_chunk + Duration::from_millis(spread + 1),
            )
            .unwrap();
        let HostedStreamObservation::Terminal {
            generation,
            text_delta: true,
            ..
        } = observed
        else {
            panic!("not a text terminal: {case}");
        };
        assert_eq!(
            generation,
            matches!(case, "paced" | "speed limit" | "longest window").then_some(
                HostedGeneration {
                    duration_ms: i32::try_from(spread).unwrap(),
                    output_tokens: 10,
                    first_token_at: first_chunk,
                }
            ),
            "{case}"
        );
    }
}

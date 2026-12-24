use super::*;
use proto::Message;

fn decoder(rpc: Rpc<'_>, stream: bool) -> Decoder {
    let (url, input) = match rpc {
        Rpc::Google { .. } => (
            endpoint(Provider::Antigravity, stream).unwrap(),
            json!({"contents":[]}),
        ),
        Rpc::Devin { .. } => (
            DEVIN_CHAT,
            json!({
                "model":"m","messages":[{"role":"user","content":"hi"}],"stream":stream
            }),
        ),
    };
    rpc.prepare(Client::new().post(url).json(&input), "m")
        .unwrap()
        .1
}

#[test]
fn catalogs_use_verified_project_and_model_uid_not_display_name() {
    let google = Rpc::Google {
        project: "test-project",
        device_key: "source",
    };
    let devin = Rpc::Devin {
        session: "session",
        device_key: "source",
    };
    assert_eq!(google.models(br#"{"models":{"m":{}}}"#).unwrap().ids, ["m"]);
    assert!(google.models(br#"{"models":{"m":{},"m":{}}}"#).is_err());
    assert!(google.models(br#"{"models":{"../escape":{}}}"#).is_err());
    let mut model = Message::default();
    model.bytes(1, "Display name");
    model.bytes(22, "model-42");
    let mut catalog = Message::default();
    catalog.bytes(1, model.0);
    assert_eq!(devin.models(&catalog.0).unwrap().ids, ["model-42"]);
    catalog.0.pop();
    assert!(devin.models(&catalog.0).is_err());
    for invalid in [&[0x80; 11][..], &[8, 0x81, 0], &[2, 0], &[9, 255], &[10, 8]] {
        assert!(proto::fields(invalid).is_err());
    }
    let http = Client::new();
    let request = google.catalog(&http).build().unwrap();
    assert_eq!(request.url().path(), "/v1internal:fetchAvailableModels");
    assert_eq!(
        request.body().unwrap().as_bytes().unwrap(),
        br#"{"project":"test-project"}"#
    );
    let untrusted = http.post(GOOGLE_GENERATE).json(&json!({
        "contents":[],"project":"untrusted","allowedCreditTypes":["paid"]
    }));
    assert!(google.prepare(untrusted, "m").is_err());
    let foreign = http.post("https://example.org").json(&json!({}));
    assert!(devin.prepare(foreign, "m").is_err());
}

#[test]
fn google_requests_carry_the_source_device_identity() {
    let client = Client::new();
    let body = json!({"contents":[{"role":"user","parts":[{"text":"hello"}]}]});
    let request = |device_key: &str| {
        let rpc = Rpc::Google {
            project: "test-project",
            device_key,
        };
        let (request, _) = rpc
            .prepare(client.post(GOOGLE_GENERATE).json(&body), "gemini-test")
            .unwrap();
        request.build().unwrap()
    };
    let first = request("source-one");
    let again = request("source-one");
    let second = request("source-two");
    let header = |request: &reqwest::Request, name: &str| {
        request
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_else(|| panic!("missing {name}"))
            .to_owned()
    };
    assert_eq!(header(&first, "x-client-name"), "antigravity");
    assert!(!header(&first, "x-client-version").is_empty());
    assert_eq!(
        header(&first, "x-machine-id"),
        header(&again, "x-machine-id")
    );
    assert_eq!(
        header(&first, "x-vscode-sessionid"),
        header(&again, "x-vscode-sessionid")
    );
    assert_ne!(
        header(&first, "x-machine-id"),
        header(&second, "x-machine-id")
    );
    assert_ne!(
        header(&first, "x-vscode-sessionid"),
        header(&second, "x-vscode-sessionid")
    );
    assert!(header(&first, "user-agent").starts_with("antigravity/hub/"));
    let catalog = Rpc::Google {
        project: "test-project",
        device_key: "source-one",
    }
    .catalog(&client)
    .build()
    .unwrap();
    assert_eq!(
        header(&catalog, "x-machine-id"),
        header(&first, "x-machine-id")
    );
}

#[test]
fn google_requests_forward_native_headers_and_use_http1_with_gzip() {
    let client = Client::new();
    let rpc = Rpc::Google {
        project: "test-project",
        device_key: "source",
    };
    let body = json!({"contents":[{"role":"user","parts":[{"text":"hello"}]}]});
    let (request, _) = rpc
        .prepare(
            client
                .post(GOOGLE_GENERATE)
                .header("x-goog-request-reason", "interactive_chat")
                .header("x-vertex-ai-llm-shared-request-type", "priority")
                .json(&body),
            "gemini-test",
        )
        .unwrap();
    let request = request.build().unwrap();
    assert_eq!(request.version(), reqwest::Version::HTTP_11);
    assert_eq!(request.headers()["x-goog-user-project"], "test-project");
    assert_eq!(
        request.headers()["x-goog-request-reason"],
        "interactive_chat"
    );
    assert_eq!(
        request.headers()["x-vertex-ai-llm-shared-request-type"],
        "priority"
    );
    assert_eq!(request.headers()["x-relay-no-http3"], "1");
    assert!(!request.headers().contains_key("content-encoding"));
    let large = json!({"contents":[{"role":"user","parts":[{"text":"x".repeat(8192)}]}]});
    let (request, _) = rpc
        .prepare(client.post(GOOGLE_GENERATE).json(&large), "gemini-test")
        .unwrap();
    let request = request.build().unwrap();
    assert_eq!(request.headers()["content-encoding"], "gzip");
    let compressed = request.body().unwrap().as_bytes().unwrap();
    let mut decoder = flate2::read::GzDecoder::new(compressed);
    let mut decoded = String::new();
    std::io::Read::read_to_string(&mut decoder, &mut decoded).unwrap();
    assert!(decoded.contains("x".repeat(8192).as_str()));
    let plain = plain_gzip_fallback(&request).expect("gzip request keeps an uncompressed replay");
    assert!(!plain.headers().contains_key("content-encoding"));
    assert!(!plain.headers().contains_key("content-length"));
    let plain_body: Value =
        serde_json::from_slice(plain.body().unwrap().as_bytes().unwrap()).unwrap();
    assert_eq!(
        plain_body["request"]["contents"][0]["parts"][0]["text"]
            .as_str()
            .unwrap()
            .len(),
        8192
    );
}

#[test]
fn devin_chat_carries_sentry_trace_and_stable_device_fingerprint() {
    let client = Client::new();
    let body = json!({"model":"m","messages":[{"role":"user","content":"hello"}]});
    let prepare = |device_key: &str| {
        let rpc = Rpc::Devin {
            session: "session",
            device_key,
        };
        rpc.prepare(client.post(DEVIN_CHAT).json(&body), "m")
            .unwrap()
            .0
            .build()
            .unwrap()
    };
    let first = prepare("source-one");
    let again = prepare("source-one");
    let second = prepare("source-two");
    let trace = first.headers()["sentry-trace"].to_str().unwrap();
    let parts: Vec<&str> = trace.split('-').collect();
    assert_eq!(parts.len(), 3);
    assert_eq!(parts[0].len(), 32);
    assert_eq!(parts[1].len(), 16);
    assert_eq!(parts[2], "1");
    assert!(!first.headers().contains_key("user-agent"));
    assert_eq!(first.headers()["x-relay-no-http3"], "1");
    let fingerprint = |request: &reqwest::Request| {
        let bytes = request.body().unwrap().as_bytes().unwrap();
        let mut fingerprint = String::new();
        for (field, value) in proto::fields(&bytes[5..]).unwrap() {
            if field != 1 {
                continue;
            }
            for (key, value) in proto::fields(value.bytes().unwrap()).unwrap() {
                if key == 31 {
                    fingerprint = value.text().unwrap().to_owned();
                }
            }
        }
        fingerprint
    };
    let first_fp = fingerprint(&first);
    assert_eq!(first_fp.len(), 732);
    assert_eq!(first_fp, fingerprint(&again));
    assert_ne!(first_fp, fingerprint(&second));
    let metadata_os = |request: &reqwest::Request| {
        let bytes = request.body().unwrap().as_bytes().unwrap();
        let mut os = String::new();
        for (field, value) in proto::fields(&bytes[5..]).unwrap() {
            if field != 1 {
                continue;
            }
            for (key, value) in proto::fields(value.bytes().unwrap()).unwrap() {
                if key == 5 {
                    os = value.text().unwrap().to_owned();
                }
            }
        }
        os
    };
    let expected =
        crate::providers::account_device_identity::AccountDeviceIdentity::new("source-one")
            .devin_os_token();
    assert_eq!(metadata_os(&first), expected);
    assert_eq!(metadata_os(&second), expected);
}

#[test]
fn google_envelope_carries_stable_session_and_native_labels() {
    let rpc = Rpc::Google {
        project: "test-project",
        device_key: "source",
    };
    let client = Client::new();
    let send = |body: &Value, context| {
        let (request, _) = rpc
            .prepare_dialog(
                client.post(GOOGLE_GENERATE).json(body),
                "gemini-test",
                super::super::Dialog {
                    owner: "k",
                    context,
                    ..Default::default()
                },
            )
            .unwrap();
        let request = request.build().unwrap();
        serde_json::from_slice::<Value>(request.body().unwrap().as_bytes().unwrap()).unwrap()
    };
    let prepare = |body| send(body, Some("one"));
    let hello = json!({"contents":[{"role":"user","parts":[{"text":"hello"}]}]});
    let first = prepare(&hello);
    let second = prepare(&json!({"contents":[
        {"role":"user","parts":[{"text":"hello"}]},
        {"role":"model","parts":[{"text":"hi"}]},
        {"role":"user","parts":[{"text":"again"}]}
    ]}));
    let other = send(&hello, Some("two"));
    assert_ne!(
        send(&hello, None)["request"]["sessionId"],
        send(&hello, None)["request"]["sessionId"]
    );
    assert_eq!(first["requestType"], "agent");
    assert_eq!(first["userAgent"], "antigravity");
    assert_eq!(
        first["request"]["sessionId"],
        second["request"]["sessionId"]
    );
    assert_eq!(
        first["request"]["labels"]["cascade_id"],
        second["request"]["labels"]["cascade_id"]
    );
    assert_eq!(
        first["request"]["labels"]["trajectory_id"],
        second["request"]["labels"]["trajectory_id"]
    );
    assert_ne!(
        first["request"]["labels"]["cascade_id"],
        other["request"]["labels"]["cascade_id"]
    );
    assert_eq!(first["request"]["labels"]["last_step_index"], "0");
    assert_eq!(second["request"]["labels"]["last_step_index"], "1");
    let first_id = first["requestId"].as_str().unwrap();
    let second_id = second["requestId"].as_str().unwrap();
    assert!(first_id.starts_with("agent/"));
    assert!(first_id.ends_with("/1"));
    assert!(second_id.ends_with("/2"));
    assert!(
        first["request"]["labels"]
            .as_object()
            .unwrap()
            .values()
            .all(Value::is_string)
    );
    assert_eq!(first["request"]["labels"]["used_claude"], "false");
    assert_eq!(first["request"]["labels"]["used_non_gemini_model"], "false");
}

#[test]
fn google_catalog_removes_denied_aliases_and_rejects_incomplete_snapshots() {
    let google = Rpc::Google {
        project: "test-project",
        device_key: "source",
    };
    for reason in [
        json!({"disabled":true}),
        json!({"enabled":true,"is_enabled":false}),
        json!({"available":false}),
        json!({"authorized":false}),
        json!({"isInternal":true}),
        json!({"internal_only":true}),
        json!({"is_public":false}),
        json!({"public":"true"}),
        json!({"visibility":"PRIVATE"}),
        json!({"visibility":true}),
    ] {
        let payload = json!({"models":{"Hidden":reason,"hidden":{"maxTokens":500}}});
        let read = google
            .models(&serde_json::to_vec(&payload).unwrap())
            .unwrap();
        assert!(read.ids.is_empty() && read.capabilities.is_empty());
    }
    for broken in [
        json!({"models":{}}),
        json!({"models":{"x":{},"other":null}}),
        json!({"models":{"x":{}},"nextPageToken":"more"}),
        json!({"models":{"x":{}},"error":{}}),
    ] {
        assert!(
            google
                .models(&serde_json::to_vec(&broken).unwrap())
                .is_err()
        );
    }
}

#[test]
fn google_catalog_keeps_the_exact_limits_separate_from_endpoint_and_quota_evidence() {
    use crate::{CapabilityStatus, ProtocolFeature, WireApi};
    let google = Rpc::Google {
        project: "test-project",
        device_key: "source",
    };
    let payload = json!({"models":{
        "Model-A":{"maxTokens":16000,"max_output_tokens":512,"visibility":"AUTHORIZED",
            "supportsAdaptiveThinking":true,"supportedMimeTypes":{"image/png":true}},
        "plain":{"quotaInfo":{"remainingFraction":0},"visibility":"PUBLIC"},
        "ambiguous":{"maxTokens":5,"max_tokens":10,"maxOutputTokens":2147483648_u64,
            "supportedMimeTypes":{"image/jpeg":true},"supported_mime_types":{"image/jpeg":false}},
        "invalid":{"maxTokens":"128","maxOutputTokens":-1,"supportsAdaptiveThinking":false,
            "supportedMimeTypes":{"image/jpg":"true","text/plain":true}}
    }});
    let read = google
        .models(&serde_json::to_vec(&payload).unwrap())
        .unwrap();
    assert_eq!(read.ids, ["Model-A", "ambiguous", "invalid", "plain"]);
    assert_eq!(read.capabilities.len(), 1);
    let row = &read.capabilities[0];
    assert_eq!(row.model_id, "Model-A");
    assert_eq!(row.upstream_wire_api, WireApi::Gemini);
    assert_eq!(row.status, CapabilityStatus::Unknown);
    assert_eq!(row.token_limits.input, Some(16000));
    assert_eq!(row.token_limits.output, Some(512));
    assert_eq!(row.token_limits.context, None);
    assert!(row.reasoning_efforts.is_empty());
    assert_eq!(row.features.len(), 2);
    for feature in [ProtocolFeature::Reasoning, ProtocolFeature::Images] {
        assert_eq!(row.features[&feature], CapabilityStatus::Declared);
    }
}

#[test]
fn google_sse_survives_split_utf8_and_rejects_incomplete_events() {
    let rpc = Rpc::Google {
        project: "test-project",
        device_key: "source",
    };
    let mut stream = decoder(rpc, true);
    let event = "data: {\"response\":{\"candidates\":[{\"text\":\"тест\",\"finishReason\":\"STOP\"}]}}\r\n\r\n";
    let mut out = Vec::new();
    for b in event.as_bytes() {
        out.extend(stream.push(&[*b], false).unwrap());
    }
    assert!(stream.push(&[], true).unwrap().is_empty());
    assert_eq!(
        strict(&event_data(&out)).unwrap()["candidates"][0]["text"],
        "тест"
    );
    assert!(decoder(rpc, true).push(b"data: {", true).is_err());
    assert!(
        decoder(rpc, false)
            .push(br#"{"error":{"message":"private"}}"#, true)
            .is_err()
    );
}

#[test]
fn devin_reuses_session_and_cascade_and_tracks_turn_boundaries() {
    let rpc = Rpc::Devin {
        session: "grant-session-turn-test",
        device_key: "source",
    };
    let client = Client::new();
    let send = |body: &Value, context| {
        let (request, _) = rpc
            .prepare_dialog(
                client.post(DEVIN_CHAT).json(body),
                "m",
                super::super::Dialog {
                    owner: "k",
                    context,
                    ..Default::default()
                },
            )
            .unwrap();
        let request = request.build().unwrap();
        let bytes = request.body().unwrap().as_bytes().unwrap();
        let mut session = String::new();
        let mut turn = None;
        let mut kind = 0;
        let mut boundary = None;
        let mut cascade = String::new();
        for (field, value) in proto::fields(&bytes[5..]).unwrap() {
            match field {
                15 => {
                    for (key, value) in proto::fields(value.bytes().unwrap()).unwrap() {
                        match key {
                            1 => session = value.text().unwrap().to_owned(),
                            2 => turn = Some(value.number().unwrap()),
                            3 => kind = value.number().unwrap(),
                            4 => boundary = Some(value.number().unwrap()),
                            _ => {}
                        }
                    }
                }
                16 => cascade = value.text().unwrap().to_owned(),
                _ => {}
            }
        }
        (session, turn, kind, boundary, cascade)
    };
    let hello = json!({"model":"m","messages":[{"role":"user","content":"hello"}]});
    let first = send(&hello, Some("one"));
    let second_body = json!({"model":"m","messages":[
        {"role":"user","content":"hello"},
        {"role":"assistant","content":"hi"},
        {"role":"user","content":"again"}
    ]});
    let third_body = json!({"model":"m","messages":[
        {"role":"user","content":"hello"},
        {"role":"assistant","content":"hi"},
        {"role":"user","content":"again"},
        {"role":"user","content":"more"}
    ]});
    let second = send(&second_body, Some("one"));
    let third = send(&third_body, Some("one"));
    let other = send(&hello, Some("two"));
    assert_eq!(other.1, None);
    assert_ne!(send(&hello, None).0, send(&hello, None).0);
    assert_eq!(first.0, second.0);
    assert_eq!(first.0, third.0);
    assert_eq!(first.4, second.4);
    assert_eq!(first.4, third.4);
    assert_eq!(first.1, None);
    assert_eq!(second.1, Some(1));
    assert_eq!(third.1, Some(2));
    assert_eq!(first.2, 4);
    assert_eq!(second.2, 4);
    assert_eq!(third.2, 4);
    assert_eq!(first.3, Some(14));
    assert_eq!(second.3, Some(14));
    assert_eq!(third.3, None);
    assert_ne!(first.0, other.0);
    assert_ne!(first.4, other.4);
}

#[test]
fn devin_does_not_dispatch_incomplete_or_ambiguous_tool_history() {
    let rpc = Rpc::Devin {
        session: "session",
        device_key: "source",
    };
    let client = Client::new();
    for stream in [false, true] {
        for args in [r#"{"n":7}"#, r#"{"n":"#, "[]", r#"{"n":7,"n":8}"#] {
            let turn = json!({"model":"m","stream":stream,"messages":[
                {"role":"user","content":"lookup"},
                {"role":"assistant","tool_calls":[{"id":"call_1","type":"function",
                    "function":{"name":"lookup","arguments":args}}]},
                {"role":"tool","tool_call_id":"call_1","content":"found"}
            ]});
            let result = rpc.prepare(client.post(DEVIN_CHAT).json(&turn), "m");
            if args == r#"{"n":7}"# {
                assert!(result.is_ok());
            } else {
                assert_eq!(result.err(), Some(UNSUPPORTED), "stream={stream} {args}");
            }
        }
    }
}

#[test]
fn devin_usage_merges_split_receipts_and_rejects_non_integral_metrics() {
    let rpc = Rpc::Devin {
        session: "session",
        device_key: "source",
    };
    for output in [1.0, 1.5, f32::NAN] {
        let mut metric = Message::default();
        metric.float(2, output);
        let mut entry = Message::default();
        entry.bytes(5, "output_tokens");
        entry.bytes(4, metric.0);
        let mut group = Message::default();
        group.bytes(1, "Token Usage");
        group.bytes(2, entry.0);
        let mut exact = Message::default();
        exact.number(2, 8);
        exact.number(4, 3);
        exact.number(5, 2);
        let mut first = Message::default();
        first.bytes(3, "ok");
        first.bytes(7, exact.0);
        let mut last = Message::default();
        last.number(5, 4);
        last.bytes(28, group.0);
        let mut wire = first.frame().unwrap();
        wire.extend(last.frame().unwrap());
        wire.extend_from_slice(b"\x02\0\0\0\x02{}");
        let result = decoder(rpc, false).push(&wire, true);
        if output == 1.0 {
            let value = strict(&result.unwrap()).unwrap();
            assert_eq!(value["usage"]["prompt_tokens"], 13);
            assert_eq!(value["usage"]["total_tokens"], 14);
        } else {
            assert!(result.is_err());
        }
    }
}

#[test]
fn connect_requires_terminal_evidence_and_exact_trailer_after_streamed_delta() {
    let rpc = Rpc::Devin {
        session: "session",
        device_key: "source",
    };
    let mut text = Message::default();
    text.bytes(3, "hello");
    let delta = text.frame().unwrap();
    let mut finish = Message::default();
    finish.number(5, 2);
    let finish = finish.frame().unwrap();
    let trailer = b"\x02\0\0\0\x02{}";
    let mut decoder = decoder(rpc, true);
    let mut events = vec![];
    for byte in &delta {
        events.extend(decoder.push(&[*byte], false).unwrap());
    }
    assert!(String::from_utf8(events).unwrap().contains("hello"));
    assert!(decoder.push(&finish, false).unwrap().is_empty());
    assert!(decoder.push(trailer, false).unwrap().is_empty());
    let terminal = String::from_utf8(decoder.push(&[], true).unwrap()).unwrap();
    assert!(terminal.ends_with("data: [DONE]\n\n"));
    assert!(!terminal.contains("usage"));
    for (metadata, valid) in [
        (json!({"x-test":["one","two"]}), true),
        (json!({"x-test":"one"}), false),
        (json!({"x-test":[1]}), false),
        (json!({"invalid header":["value"]}), false),
        (json!({"x-test":["line\nbreak"]}), false),
    ] {
        let payload = json!({"metadata":metadata}).to_string();
        let mut tail = vec![2];
        tail.extend((payload.len() as u32).to_be_bytes());
        tail.extend(payload.as_bytes());
        for stream in [false, true] {
            let mut check = self::decoder(rpc, stream);
            check.push(&delta, false).unwrap();
            check.push(&finish, false).unwrap();
            assert_eq!(check.push(&tail, true).is_ok(), valid, "{metadata}");
        }
    }
    for tail in [
        b"".as_slice(),
        &trailer[..6],
        b"\x02\0\0\0\x0c{\"error\":{}}",
        b"\x01\0\0\0\0",
        b"\x00\xff\xff\xff\xff",
        b"\x02\0\0\0\x02{}x",
    ] {
        let mut broken = self::decoder(rpc, false);
        broken.push(&delta, false).unwrap();
        broken.push(&finish, false).unwrap();
        assert!(broken.push(tail, true).is_err());
    }
    assert!(self::decoder(rpc, false).push(trailer, true).is_err());
}

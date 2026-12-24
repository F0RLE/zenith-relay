use super::*;
use WireApi::{ChatCompletions, Gemini, Responses};

fn supplier() -> ProviderSource {
    let p = partner::Provider::Antigravity;
    source(
        KeyConnector::Partner(p),
        &p.hosted_endpoint().unwrap(),
        Gemini,
    )
}

#[tokio::test]
async fn one_claim_measures_both_physical_bodies_after_a_gzip_rejection() {
    struct Meter(SingleSend, std::sync::Mutex<Vec<HostedSendObservation>>);
    impl HostedDispatchAuthority for Meter {
        fn claim<'a>(&'a self, a: &'a HostedAttempt) -> BoxFuture<'a, Result<(), ClaimError>> {
            self.0.claim(a)
        }

        fn observes_sends(&self) -> bool {
            true
        }

        fn observe_send(&self, send: HostedSendObservation) {
            self.1.lock().unwrap().push(send);
        }
    }
    let (client, peer) = auth_fixture::serve(
        [
            (415, "{}".to_owned()),
            (200, json!({"response":reply(Gemini)}).to_string()),
        ]
        .map(|(status, body)| {
            (
                "cloudcode-pa.googleapis.com".into(),
                "POST /v1internal:generateContent".into(),
                status,
                "application/json",
                body,
            )
        })
        .into(),
    )
    .await;
    let runtime = HostedTextRuntime::new(supplier(), client).unwrap();
    let body = hosted_probe_body(Gemini, MODEL, &"fixture ".repeat(1400), 64, false).to_string();
    let (mut attempt, request, once) = admitted(Gemini, false, "gzip", &body);
    attempt.max_input_bytes = 32_768;
    let meter = Meter(once, Default::default());
    let reply = runtime.execute(&attempt, request, &meter).await.unwrap();
    assert_eq!(reply.usage.billable(), [Some(8), Some(2), Some(1)]);
    let sent = peer.await.unwrap();
    let samples = meter.1.into_inner().unwrap();
    assert_eq!(sent.len(), 2);
    assert_eq!(samples.len(), 2);
    let mut decoded = Vec::new();
    std::io::Read::read_to_end(
        &mut flate2::read::GzDecoder::new(sent[0].body.as_slice()),
        &mut decoded,
    )
    .unwrap();
    assert_eq!(decoded, sent[1].body);
    for (index, encoding) in ["gzip", "identity"].into_iter().enumerate() {
        let sample = samples[index];
        assert_eq!(sample.uncompressed_bytes, decoded.len());
        assert_eq!(sample.body_bytes, sent[index].body.len());
        assert_eq!(sample.delivery, "full");
        assert_eq!(sample.encoding, encoding);
    }
}

fn frames(wrong_model: bool) -> String {
    let mut answer = reply(Gemini);
    let usage = answer["usageMetadata"].take();
    let parts = answer["candidates"][0]["content"].take();
    let version = if wrong_model { "other" } else { MODEL };
    [
        json!({"candidates":[{"index":0,"content":parts}]}),
        json!({"candidates":[{"index":0,"finishReason":"STOP"}]}),
        json!({"usageMetadata":usage,"modelVersion":version}),
    ]
    .iter()
    .map(|response| format!("data: {}\n\n", json!({"response":response})))
    .collect()
}

#[tokio::test]
async fn converted_cloud_code_binds_native_signatures_and_waits_for_trailing_usage() {
    for wire in [Responses, ChatCompletions] {
        let mut tool = reply(Gemini);
        tool["candidates"][0]["content"]["parts"] = json!([{
            "functionCall":{"name":"status","id":"call_1","args":{}},
            "thoughtSignature":"c2lnbmVk"
        }]);
        let post = "POST /v1internal:generateContent";
        let stream_post = "POST /v1internal:streamGenerateContent?alt=sse";
        let (client, peer) = auth_fixture::serve(
            [
                (
                    post,
                    "application/json",
                    json!({"response":tool}).to_string(),
                ),
                (stream_post, "text/event-stream", frames(true)),
                (stream_post, "text/event-stream", frames(false)),
            ]
            .map(|(path, mime, body)| {
                (
                    "cloudcode-pa.googleapis.com".into(),
                    path.into(),
                    200,
                    mime,
                    body,
                )
            })
            .into(),
        )
        .await;
        for case in ["key", "proxy", "endpoint"] {
            let mut invalid = supplier();
            match case {
                "key" => invalid.api_key = "not-a-grant".into(),
                "proxy" => invalid.proxy_url = Some("http://127.0.0.1:1234".into()),
                _ => invalid.base_url = "https://generativelanguage.googleapis.com/v1beta".into(),
            }
            assert!(HostedTextRuntime::for_client(invalid, client.clone(), wire).is_err());
        }
        let history = HostedConversionHistory::default();
        let runtime = HostedTextRuntime::for_client(supplier(), client, wire)
            .unwrap()
            .with_conversion_history(&history);
        let mut turn = hosted_probe_body(wire, MODEL, "status?", 64, false);
        let f = json!({"name":"status","parameters":{"type":"object","properties":{}}});
        turn["tools"] = if wire == Responses {
            turn["input"] = json!([{"role":"user","content":"status?"}]);
            json!([{"type":"function","name":"status","parameters":f["parameters"]}])
        } else {
            json!([{"type":"function","function":f}])
        };
        let body = turn.to_string();
        let (mut small, request, once) = admitted(wire, false, "small", &body);
        small.max_input_bytes = 480;
        assert!(body.len() < small.max_input_bytes);
        assert!(matches!(
            runtime.execute(&small, request, &once).await,
            Err(HostedExecutionError::InvalidRequest)
        ));
        assert!(!once.0.load(Ordering::SeqCst));
        let parse = |body: &str, stream, session: &str| {
            let uri = hosted_text_path(wire, MODEL, stream)
                .unwrap()
                .parse()
                .unwrap();
            let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, &[42; 32]);
            let mut headers = axum::http::HeaderMap::new();
            headers.insert("x-session-id", session.parse().unwrap());
            HostedTextRequest::parse_http(&uri, body.as_bytes(), &key, &headers).unwrap()
        };
        let initial = parse(&body, false, "dialog");
        let bytes = std::str::from_utf8(initial.body()).unwrap();
        let (mut attempt, request, once) = admitted(wire, false, "tool", bytes);
        attempt.body_binding = initial.body_binding();
        let answer = runtime.execute(&attempt, request, &once).await.unwrap();
        assert_eq!(answer.usage.billable(), [Some(8), Some(2), Some(1)]);
        assert!(!answer.body.to_string().contains("c2lnbmVk"));
        desktop::append_result(wire, &mut turn, &answer.body);
        answer.conversion_commit.unwrap().commit();
        turn["stream"] = true.into();
        let body = turn.to_string();
        let current = parse(&body, true, "dialog");
        let other = parse(&body, true, "other-dialog");
        assert!(
            history
                .target(&current, "fixture", "key", 1)
                .unwrap()
                .found()
        );
        assert!(!history.target(&other, "fixture", "key", 1).unwrap().found());
        let bytes = std::str::from_utf8(current.body()).unwrap();
        for wrong in [true, false] {
            let (mut attempt, request, once) = admitted(wire, true, "reply", bytes);
            attempt.body_binding = current.body_binding();
            let mut stream = runtime
                .start_stream(
                    &attempt,
                    request,
                    &once,
                    Instant::now() + Duration::from_secs(10),
                )
                .await
                .unwrap();
            let mut terminal = None;
            let mut output = Vec::new();
            loop {
                match stream.next_frame().await {
                    Ok(Some(frame)) => {
                        output.extend(frame.bytes);
                        if let HostedStreamObservation::Terminal { usage, .. } = frame.observation {
                            assert!(terminal.replace(usage.billable()).is_none());
                        }
                    }
                    Ok(None) => break,
                    Err(_) if wrong => break,
                    Err(err) => panic!("{err:?}"),
                }
            }
            let output = String::from_utf8(output).unwrap();
            let end = if wire == Responses {
                "response.completed"
            } else {
                "[DONE]"
            };
            assert_eq!(output.contains(end), !wrong);
            assert_eq!(terminal, (!wrong).then_some([Some(8), Some(2), Some(1)]));
            if wrong {
                assert!(stream.take_conversion_commit().is_none());
            }
        }
        let sent = peer.await.unwrap();
        assert_eq!(sent.len(), 3);
        let payload: Value = serde_json::from_slice(&sent[2].body).unwrap();
        assert_eq!(payload["project"], "project-id");
        assert_eq!(payload["model"], MODEL);
        let next = &payload["request"];
        assert_eq!(next["generationConfig"]["maxOutputTokens"], 64);
        assert!(next["contents"].to_string().contains("c2lnbmVk"));
        assert!(next["contents"].to_string().contains("functionResponse"));
        assert!(next.get("continuationToken").is_none());
    }
}

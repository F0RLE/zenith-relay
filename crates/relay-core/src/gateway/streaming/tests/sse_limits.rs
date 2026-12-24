use super::*;

#[tokio::test]
async fn oversized_native_events_fail_once_and_retain_known_usage() {
    for protocol in [
        WireApi::Responses,
        WireApi::ChatCompletions,
        WireApi::Messages,
        WireApi::Gemini,
    ] {
        let events = Arc::new(Mutex::new(Vec::new()));
        let mut stream =
            usage_stream_with_events(stream::iter([Ok(Bytes::from_static(b"x"))]), events.clone());
        stream.event.as_mut().unwrap().wire_api = protocol;
        stream.event.as_mut().unwrap().input_tokens = Some(7);
        stream.event.as_mut().unwrap().output_tokens = Some(3);
        stream.native_gemini = protocol == WireApi::Gemini;
        stream
            .sse_pending
            .resize(crate::protocol::sse::MAX_EVENT_BYTES, b'x');

        let output = stream.next().await.unwrap().unwrap();
        let failure = parse_sse_event(&output);
        assert_eq!(failure.outcome, Some(TerminalOutcome::Failure));
        if protocol == WireApi::Responses {
            assert_eq!(
                failure.error_category,
                Some(error_codes::STREAM_EVENT_TOO_LARGE)
            );
        } else {
            let payload = failure.event_payload.unwrap();
            let error = &payload["error"];
            assert!(error["message"].as_str().unwrap().contains("size limit"));
            match protocol {
                WireApi::Gemini => assert_eq!(error["code"], 502),
                WireApi::Messages => {
                    assert_eq!(error["details"]["error_code"], "stream_event_too_large")
                }
                WireApi::ChatCompletions => assert_eq!(error["code"], "stream_event_too_large"),
                _ => unreachable!(),
            }
        }
        assert!(stream.terminated);
        assert!(stream.sse_pending.is_empty());
        assert!(stream.next().await.is_none());
        drop(stream);

        let recorded = events.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        assert!(!recorded[0].success);
        assert_eq!(
            recorded[0].error_category.as_deref(),
            Some(error_codes::STREAM_EVENT_TOO_LARGE)
        );
        assert_eq!(recorded[0].input_tokens, Some(7));
        assert_eq!(recorded[0].output_tokens, Some(3));
    }
}

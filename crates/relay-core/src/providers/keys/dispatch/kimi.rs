use super::*;
use WireApi::{ChatCompletions, Gemini, GeminiInteractions, Messages, Responses};
use partner::Provider::{KimiAi, KimiCom};

#[tokio::test]
async fn converted_kimi_text_checks_the_issuer_model_and_original_usage() {
    for (wire, physical) in [
        (Messages, Responses),
        (Responses, ChatCompletions),
        (ChatCompletions, Responses),
        (Messages, ChatCompletions),
        (Gemini, Responses),
        (Gemini, ChatCompletions),
        (GeminiInteractions, Responses),
        (GeminiInteractions, ChatCompletions),
    ] {
        let connector = KeyConnector::Partner(KimiAi);
        let endpoint = KimiAi.hosted_endpoint_for(physical).unwrap();
        let supplier = || source(connector, &endpoint, physical);
        let body = metered_reply(connector, physical);
        let frames = sse(physical, false, body.clone());
        let wrong = frames.replace("\"model\":\"fixture\"", "\"model\":\"another\"");
        let path = expected_target(
            connector,
            &url::Url::parse(super::super::KIMI_AI).unwrap(),
            physical,
            false,
        );
        let (client, peer) = auth_fixture::serve(
            [
                ("application/json", body.to_string()),
                ("text/event-stream", wrong),
                ("text/event-stream", frames),
            ]
            .map(|(mime, body)| ("api.kimi.ai".into(), path.clone(), 200, mime, body))
            .into(),
        )
        .await;
        for foreign in [KeyConnector::KimiCode, KeyConnector::Partner(KimiCom)] {
            let other = source(foreign, &endpoint, physical);
            assert!(HostedTextRuntime::for_client(other, client.clone(), wire).is_err());
        }
        let other = KimiCom.hosted_endpoint_for(physical).unwrap();
        assert!(hosted_conversion_wire(&other, wire).is_none());
        let engine = HostedTextRuntime::for_client(supplier(), client, wire).unwrap();
        let prompt = |stream| hosted_probe_body(wire, MODEL, "Check", 64, stream).to_string();
        let request = prompt(false);
        let (attempt, req, once) = admitted(wire, false, "text", &request);
        let answer = engine.execute(&attempt, req, &once).await.unwrap();
        assert!(hosted_has_text(wire, &answer.body));
        assert_eq!(answer.usage.billable(), [Some(8), Some(2), Some(1)]);
        assert!(answer.conversion_commit.is_none());
        let request = prompt(true);
        for valid in [false, true] {
            let (attempt, req, once) = admitted(wire, true, "stream", &request);
            let mut stream = engine
                .start_stream(
                    &attempt,
                    req,
                    &once,
                    Instant::now() + Duration::from_secs(10),
                )
                .await
                .unwrap();
            if !valid {
                assert!(stream.next_frame().await.is_err());
                assert!(stream.take_conversion_commit().is_none());
                continue;
            }
            let mut terminal = None;
            let mut output = Vec::new();
            while let Some(frame) = stream.next_frame().await.unwrap() {
                assert!(frame.responses_event.is_none());
                output.extend(frame.bytes);
                if let HostedStreamObservation::Terminal { usage, .. } = frame.observation {
                    assert!(terminal.replace(usage.billable()).is_none());
                }
            }
            assert_eq!(terminal, Some([Some(8), Some(2), Some(1)]));
            let output = String::from_utf8(output).unwrap();
            assert!(output.contains("OK"));
            assert_eq!(output.contains("message_stop"), wire == Messages);
            assert_eq!(output.contains("response.completed"), wire == Responses);
            assert_eq!(output.contains("[DONE]"), wire == ChatCompletions);
            assert_eq!(output.contains("finishReason"), wire == Gemini);
            assert_eq!(
                output.contains("interaction.completed"),
                wire == GeminiInteractions
            );
        }
        assert_eq!(peer.await.unwrap().len(), 3);
    }
}

#[tokio::test]
async fn converted_kimi_failure_preserves_terminal_meter_not_the_supplier_error() {
    let source = source(
        KeyConnector::Partner(KimiAi),
        super::super::KIMI_AI,
        Responses,
    );
    let created = json!({"type":"response.created","response":{
        "id":"resp_supplier","model":MODEL,"status":"in_progress","output":[]}});
    let failed = json!({"type":"response.failed","response":{
        "id":"resp_supplier","model":MODEL,"status":"failed","output":[],
        "error":{"code":"project_spend_limit_exceeded","message":"private-upstream"},
        "usage":{"input_tokens":8,"input_tokens_details":{"cached_tokens":2},"output_tokens":0}}});
    let (client, peer) = auth_fixture::serve(vec![(
        "api.kimi.ai".into(),
        "POST /coding/v1/responses".into(),
        200,
        "text/event-stream",
        format!("data: {created}\n\ndata: {failed}\n\n"),
    )])
    .await;
    let runtime = HostedTextRuntime::for_client(source, client, Messages).unwrap();
    let body = hosted_probe_body(Messages, MODEL, "Check", 64, true).to_string();
    let (attempt, request, once) = admitted(Messages, true, "failed", &body);
    let mut stream = runtime
        .start_stream(
            &attempt,
            request,
            &once,
            Instant::now() + Duration::from_secs(10),
        )
        .await
        .unwrap();
    let start = stream.next_frame().await.unwrap().unwrap();
    assert!(start.responses_event.is_none());
    let end = stream.next_frame().await.unwrap().unwrap();
    assert!(end.bytes.is_empty() && end.responses_event.is_none());
    assert_eq!(end.failure_issue(), Some(HostedServiceIssue::Budget));
    let HostedStreamObservation::Terminal { kind, usage, .. } = end.observation else {
        panic!("missing failure terminal");
    };
    assert_eq!(kind, HostedTerminalKind::Failed);
    assert_eq!(usage.billable(), [Some(8), Some(2), Some(0)]);
    assert!(stream.take_conversion_commit().is_none());
    assert_eq!(peer.await.unwrap().len(), 1);
}

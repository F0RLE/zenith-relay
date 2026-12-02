use super::*;

#[test]
fn converted_responses_envelope_and_text_match_json_and_sse_contracts() {
    let client = WireApi::Responses;
    for upstream in WireApi::ALL_NATIVE
        .into_iter()
        .filter(|wire| *wire != client)
    {
        let request = input(client);
        let json = prepare(client, upstream, &request, false)
            .translate_response_bytes(&serde_json::to_vec(&output(upstream)).unwrap())
            .unwrap()
            .unwrap();
        let mut bridge = prepare(client, upstream, &request, true)
            .into_stream_bridge()
            .unwrap();
        for piece in sse(upstream).chunks(7) {
            bridge.push(piece);
        }
        bridge.finish();
        let response = bridge.completed().unwrap().response_body.clone();
        for body in [json.response_body(), &response] {
            assert_eq!(body["object"], "response");
            assert!(body["created_at"].as_u64().unwrap() > 0);
            assert_eq!(body["model"], "test");
            assert_eq!(body["parallel_tool_calls"], true);
            assert_eq!(body["tool_choice"], "auto");
            assert_eq!(body["tools"], json!([]));
            assert_eq!(body["output"][0]["content"][0]["logprobs"], json!([]));
        }
        let mut kinds = Vec::new();
        while let Some(frame) = bridge.pop_output() {
            let payload: Value = serde_json::from_slice(&crate::protocol::sse_data(&frame))
                .expect("Responses uses semantic events, not a [DONE] marker");
            let kind = payload["type"].as_str().unwrap();
            assert_eq!(payload["sequence_number"], kinds.len());
            let wire = std::str::from_utf8(&frame).unwrap();
            assert!(wire.starts_with(&format!("event: {kind}\n")));
            match kind {
                "response.created" => {
                    for field in [
                        "id",
                        "object",
                        "model",
                        "created_at",
                        "parallel_tool_calls",
                        "tool_choice",
                        "tools",
                    ] {
                        assert_eq!(payload["response"][field], response[field]);
                    }
                    assert!(payload["response"]["usage"].is_null());
                }
                "response.content_part.added" | "response.content_part.done" => {
                    assert_eq!(payload["part"]["logprobs"], json!([]));
                }
                "response.output_text.delta" | "response.output_text.done" => {
                    assert_eq!(payload["logprobs"], json!([]));
                }
                "response.completed" => assert_eq!(payload["response"], response),
                _ => {}
            }
            kinds.push(kind.to_owned());
        }
        assert_eq!(kinds[0], "response.created");
        assert_eq!(kinds.last().unwrap(), "response.completed");
        assert!(
            kinds
                .iter()
                .any(|kind| kind == "response.output_text.delta")
        );
        assert!(kinds.iter().any(|kind| kind == "response.output_text.done"));
    }
}

#[test]
fn responses_output_text_without_logprob_observations_can_be_replayed() {
    let client = WireApi::Responses;
    for upstream in WireApi::ALL_NATIVE
        .into_iter()
        .filter(|wire| *wire != client)
    {
        let mut request = json!({"input":[
            {"role":"user","content":"Hello"},
            {"type":"message","role":"assistant","status":"completed","content":[
                {"type":"output_text","text":"Hi","annotations":[],"logprobs":[]}
            ]},
            {"role":"user","content":"Continue"}
        ]});
        assert!(
            try_convert(client, upstream, &request, false).is_ok(),
            "{upstream:?}"
        );
        for invalid in [json!(true), json!([{"token":"Hi","logprob":0}])] {
            request["input"][1]["content"][0]["logprobs"] = invalid;
            assert_eq!(
                try_convert(client, upstream, &request, false)
                    .unwrap_err()
                    .parameter(),
                Some("input[].content[].logprobs"),
                "{upstream:?}"
            );
        }
    }
}

#[test]
fn converted_responses_echo_client_tool_controls_without_exposing_upstream_names() {
    let tools = json!([{"type":"function","name":"lookup","parameters":{"type":"object","properties":{}},"strict":false}]);
    let request = json!({
        "model":"test","input":"Hello","tools":tools,"tool_choice":"none","parallel_tool_calls":false
    });
    let result = prepare(
        WireApi::Responses,
        WireApi::ChatCompletions,
        &request,
        false,
    )
    .translate_response_bytes(&serde_json::to_vec(&output(WireApi::ChatCompletions)).unwrap())
    .unwrap()
    .unwrap();
    let body = result.response_body();
    assert_eq!(body["tools"], tools);
    assert_eq!(body["tool_choice"], "none");
    assert_eq!(body["parallel_tool_calls"], false);
}

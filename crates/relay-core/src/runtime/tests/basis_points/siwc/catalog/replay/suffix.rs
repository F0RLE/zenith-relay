use super::*;

#[tokio::test]
async fn siwc_catalog_returning_socket_verifies_only_the_materialized_public_suffix() {
    for (stream, materialized) in [(false, true), (true, true), (false, false)] {
        let siwc = AccessServer::start(json!([]), false).await;
        let native = AccessServer::start(json!([]), false).await;
        siwc.state.stream_generations.store(true, Ordering::SeqCst);
        let trace = json!({"turn_id":"00000000-0000-4000-8000-000000000004"});
        let reasoning = json!({"type":"reasoning","id":"rs_middle","summary":[],
            "metadata":trace,"internal_chat_message_metadata_passthrough":trace});
        let text = answer()["output"][0].clone();
        crate::poison::mutex(&siwc.state.generation_replies).extend([
            (StatusCode::OK, response("resp_first", json!([text]))),
            (
                StatusCode::OK,
                response("resp_middle", json!([reasoning, text])),
            ),
            (StatusCode::OK, response("resp_resumed", json!([text]))),
            (StatusCode::OK, answer()),
        ]);
        let usage = Arc::new(Mutex::new(Vec::<crate::UsageEvent>::new()));
        let capture = usage.clone();
        let mut runtime = runtime(&siwc, &native).await;
        let settings = Arc::get_mut(&mut runtime).unwrap();
        settings.diagnostics_enabled = if stream { || false } else { || true };
        settings.usage = Arc::new(move |event| crate::poison::mutex(&capture).push(event));
        let (base, task) = recovery::gateway(runtime).await;
        let client = retry_admission::bounded_client();
        let mut body = request(stream);
        let mut history = body["input"].as_array().unwrap().clone();
        let first = turn(&client, &base, &body, SESSION).await;
        let middle_input = json!({"role":"user","content":"Middle turn"});
        history.extend([text.clone(), middle_input.clone()]);
        body["previous_response_id"] = first["id"].clone();
        body["input"] = json!([middle_input]);
        let middle = turn(&client, &base, &body, "synthetic-second-lane").await;
        history.extend_from_slice(middle["output"].as_array().unwrap());
        let resume = json!({"role":"user","content":"Resume"});
        history.push(resume.clone());
        if materialized {
            body["previous_response_id"] = middle["id"].clone();
            body["input"] = json!([resume]);
        } else {
            body.as_object_mut().unwrap().remove("previous_response_id");
            body["input"] = json!(history);
        }
        let resumed = turn(&client, &base, &body, SESSION).await;
        assert_eq!(
            history[3].as_object_mut().unwrap().remove("metadata"),
            Some(trace)
        );
        let suffix = json!({"role":"user","content":"Text only"});
        history.extend([text, suffix.clone()]);
        body.as_object_mut().unwrap().remove("previous_response_id");
        body["input"] = Value::Array(history);
        body["tools"] = json!([]);
        body["parallel_tool_calls"] = json!(false);
        turn(&client, &base, &body, SESSION).await;

        let frames = crate::poison::mutex(&siwc.state.websocket_bodies);
        assert_eq!(frames.len(), 4);
        assert_eq!(siwc.state.websocket_requests.load(Ordering::SeqCst), 2);
        assert!(frames[1].get("previous_response_id").is_none());
        assert_eq!(frames[2]["previous_response_id"], first["id"]);
        assert_eq!(frames[2]["input"].as_array().unwrap().len(), 4);
        assert_eq!(frames[2]["input"][1], reasoning);
        if materialized {
            assert_eq!(frames[3]["previous_response_id"], resumed["id"]);
            assert_eq!(frames[3]["input"], json!([suffix]));
            assert_eq!(frames[3]["tool_choice"], "none");
            assert_eq!(frames[3]["parallel_tool_calls"], false);
        } else {
            assert!(frames[3].get("previous_response_id").is_none());
            assert_eq!(frames[3]["input"], body["input"]);
        }
        if !stream {
            let events = crate::poison::mutex(&usage);
            let mut payloads = physical_payloads(&events);
            let removal = payloads.next().unwrap();
            assert_eq!(
                removal.socket_prior_turn_omissions,
                Some(u32::from(materialized))
            );
            assert_eq!(
                payloads.next().unwrap().socket_materialized_turns,
                materialized.then_some(1)
            );
        }
        task.abort();
    }
}

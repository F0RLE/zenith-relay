use super::*;

#[tokio::test]
async fn siwc_catalog_reactivation_rebuilds_only_current_approved_definitions() {
    for (stream, change, compact) in [
        (false, false, false),
        (true, false, false),
        (false, true, false),
        (false, false, true),
        (true, true, true),
    ] {
        let siwc = AccessServer::start(json!([]), false).await;
        let native = AccessServer::start(json!([]), false).await;
        siwc.state
            .stream_generations
            .store(stream, Ordering::SeqCst);
        let mut replies = vec![
            (StatusCode::OK, lookup_tools("private", &["files.list"])),
            (StatusCode::OK, answer()),
        ];
        for id in ["disabled", "still_disabled"] {
            replies.push((StatusCode::OK, response(id, answer()["output"].clone())));
        }
        if !change {
            replies.push((StatusCode::OK, list_call()));
        }
        replies.push((StatusCode::OK, response("done", answer()["output"].clone())));
        crate::poison::mutex(&siwc.state.generation_replies).extend(replies);
        let usage = Arc::new(Mutex::new(Vec::<crate::UsageEvent>::new()));
        let capture = usage.clone();
        let mut runtime = runtime(&siwc, &native).await;
        let settings = Arc::get_mut(&mut runtime).unwrap();
        settings.diagnostics_enabled = if stream { || false } else { || true };
        settings.usage = Arc::new(move |event| crate::poison::mutex(&capture).push(event));
        let (base, task) = recovery::gateway(runtime).await;
        let client = retry_admission::bounded_client();
        let mut body = list_catalog(stream);
        let mut result = turn(&client, &base, &body, SESSION).await;
        let mut tools = std::mem::replace(&mut body["tools"], json!([]));
        body["parallel_tool_calls"] = json!(false);
        if compact {
            body["input"][0]["content"] = json!("Compacted before disabling tools");
        }
        for text in ["summarize", "continue"] {
            let input = body["input"].as_array_mut().unwrap();
            input.extend_from_slice(result["output"].as_array().unwrap());
            input.push(json!({"role":"user","content":text}));
            result = turn(&client, &base, &body, SESSION).await;
        }
        if change {
            tools[32]["tools"][1]["description"] = json!("new schema");
        }
        body["tools"] = tools;
        body["parallel_tool_calls"] = json!(true);
        body["input"] = json!([{"role":"user","content":"new compacted history"}]);
        let resumed = turn(&client, &base, &body, SESSION).await;
        if !change {
            assert_eq!(resumed["output"], list_call()["output"]);
            let input = body["input"].as_array_mut().unwrap();
            input.extend_from_slice(resumed["output"].as_array().unwrap());
            input.push(json!({
                "type":"function_call_output","call_id":"call_native_list","output":"ok"
            }));
            assert_eq!(turn(&client, &base, &body, SESSION).await["id"], "done");
        }
        let frames = crate::poison::mutex(&siwc.state.websocket_bodies);
        assert_eq!(siwc.state.websocket_requests.load(Ordering::SeqCst), 1);
        assert_eq!(frames.len(), if change { 5 } else { 6 });
        for (index, frame) in frames[2..4].iter().enumerate() {
            assert_eq!(frame["parallel_tool_calls"], false);
            assert_eq!(frame["tools"], json!([]));
            if compact {
                assert!(frame.get("tool_choice").is_none());
                if index == 0 {
                    assert!(frame.get("previous_response_id").is_none());
                    assert_eq!(frame["input"].as_array().unwrap().len(), 3);
                    continue;
                }
            } else {
                assert_eq!(frame["tool_choice"], "none");
            }
            assert_eq!(frame["input"].as_array().unwrap().len(), 1);
            assert!(frame["previous_response_id"].is_string());
        }
        let full = &frames[4];
        assert!(full.get("previous_response_id").is_none());
        assert_eq!(full["parallel_tool_calls"], true);
        assert!(!full.to_string().contains("call_private"));
        let items = full["input"].as_array().unwrap();
        assert!(items.contains(&body["input"][0]));
        if change {
            assert_eq!(items.last().unwrap(), &body["input"][0]);
        } else {
            let restored = items.last().unwrap();
            assert_eq!(restored["type"], "additional_tools");
            assert_eq!(restored["tools"][0]["name"], "files");
            assert_eq!(restored["tools"][0]["tools"][0]["name"], "list");
            assert_eq!(frames[5]["previous_response_id"], "resp_native_list");
            assert_eq!(frames[5]["input"].as_array().unwrap().len(), 1);
        }
        if !stream {
            let events = crate::poison::mutex(&usage);
            let mut sends = physical_payloads(&events);
            let resumed = sends.nth(usize::from(!change)).unwrap();
            assert_eq!(resumed.socket_restored_tools, (!change).then_some(1));
            assert_eq!(resumed.socket_preparation_refreshed, None);
            assert_eq!(
                sends.last().unwrap().socket_preparation_refreshed,
                Some(false)
            );
        }
        task.abort();
    }
}

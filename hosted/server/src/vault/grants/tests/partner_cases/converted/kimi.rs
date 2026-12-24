use super::*;

pub(super) async fn source(db: &PgPool, vault: Vault, endpoint: &str) -> (Vault, Uuid) {
    let (op, upload) = authorize(db, endpoint, MARKER, None).await;
    let (steps, _) = partner_device::transcript(KimiAi, true, unix_time_ms());
    let (http, login) = oauth_peer::peer(steps).await;
    let vault = partner_issuer(vault, KimiAi, http);
    let id = vault
        .grant_target(ORIGIN, op, &upload)
        .await
        .unwrap()
        .source;
    let worker = crate::transfers::router(ORIGIN, vault.clone())
        .await
        .unwrap();
    let saved = device_intake::poll_device(&worker, op, MARKER, id).await;
    assert_eq!(saved["grant_info"]["renewable"], true);
    assert_eq!(login.await.unwrap().len(), 2);
    (vault, id)
}

pub(super) fn responses(tool: bool) -> Value {
    let item = if tool {
        json!({"type":"function_call","id":"fc_1","call_id":"call_1","name":"echo",
            "arguments":"{\"value\":\"OK\"}","status":"completed"})
    } else {
        json!({"type":"message","id":"msg_1","role":"assistant","status":"completed",
            "content":[{"type":"output_text","text":"done","annotations":[]}]})
    };
    json!({"object":"response","id":"resp_supplier","model":"model","status":"completed",
        "output":[item],"usage":{"input_tokens":8,"input_tokens_details":{"cached_tokens":2},
            "output_tokens":1,"total_tokens":9}})
}

fn responses_stream(tool: bool, cut: bool) -> String {
    let full = responses(tool);
    let mut start = full.clone();
    start["status"] = json!("in_progress");
    start["output"] = json!([]);
    start["usage"]["output_tokens"] = json!(0);
    start["usage"]["total_tokens"] = json!(8);
    let mut item = full["output"][0].clone();
    item["status"] = json!("in_progress");
    if tool {
        item["arguments"] = json!("");
    } else {
        item["content"] = json!([]);
    }
    let mut events = vec![
        json!({"type":"response.created","response":start}),
        json!({"type":"response.output_item.added","output_index":0,"item":item}),
    ];
    if tool {
        let args = &full["output"][0]["arguments"];
        events.extend([
            json!({"type":"response.function_call_arguments.delta","output_index":0,"item_id":"fc_1","delta":args}),
            json!({"type":"response.function_call_arguments.done","output_index":0,"item_id":"fc_1","arguments":args}),
        ]);
    } else {
        events.extend([
            json!({"type":"response.content_part.added","output_index":0,"content_index":0,"item_id":"msg_1",
                "part":{"type":"output_text","text":"","annotations":[]}}),
            json!({"type":"response.output_text.delta","output_index":0,"content_index":0,"item_id":"msg_1","delta":"done"}),
            json!({"type":"response.output_text.done","output_index":0,"content_index":0,"item_id":"msg_1","text":"done"}),
            json!({"type":"response.content_part.done","output_index":0,"content_index":0,"item_id":"msg_1",
                "part":full["output"][0]["content"][0]}),
        ]);
    }
    events.push(
        json!({"type":"response.output_item.done","output_index":0,"item":full["output"][0]}),
    );
    if cut {
        start["usage"] = full["usage"].clone();
        events.push(json!({"type":"response.in_progress","response":start}));
    } else {
        events.push(json!({"type":"response.completed","response":full}));
    }
    events
        .into_iter()
        .enumerate()
        .map(|(i, mut event)| {
            event["sequence_number"] = json!(i);
            format!(
                "event: {}\ndata: {event}\n\n",
                event["type"].as_str().unwrap()
            )
        })
        .collect()
}

fn chat(tool: bool) -> Value {
    let (finish, msg) = if tool {
        (
            "tool_calls",
            json!({"role":"assistant","content":null,"tool_calls":[
                {"type":"function","id":"call_1","function":{"name":"echo","arguments":"{\"value\":\"OK\"}"}}
            ]}),
        )
    } else {
        ("stop", json!({"role":"assistant","content":"done"}))
    };
    json!({"object":"chat.completion","id":"chatcmpl_1","model":"model",
        "choices":[{"index":0,"message":msg,"finish_reason":finish}],
        "usage":{"prompt_tokens":8,"cached_tokens":2,"completion_tokens":1,"total_tokens":9}})
}

fn chat_stream(tool: bool, cut: bool) -> String {
    chat_frames(tool, cut, None)
}

fn chat_frames(tool: bool, cut: bool, thought: Option<&str>) -> String {
    let full = chat(tool);
    let choice = &full["choices"][0];
    let mut delta = choice["message"].clone();
    if let Some(thought) = thought {
        delta["reasoning_content"] = json!(thought);
    }
    let mut deltas = Vec::new();
    if tool {
        delta["tool_calls"][0]["index"] = json!(0);
        delta["tool_calls"][0]["function"]["arguments"] = json!("{\"value\":");
        deltas.push(delta);
        deltas.push(json!({"tool_calls":[{"index":0,"function":{"arguments":"\"OK\"}"}}]}));
    } else {
        if !cut {
            delta["reasoning_content"] = json!("fixture-private-stream");
        }
        deltas.push(delta);
    }
    let chunk = |choices: Value, usage: Value| {
        let frame = json!({"object":"chat.completion.chunk","id":"chatcmpl_1","model":"model",
            "choices":choices,"usage":usage});
        format!("data: {frame}\n\n")
    };
    let mut stream = String::new();
    for part in deltas {
        stream += &chunk(
            json!([{"index":0,"delta":part,"finish_reason":null}]),
            Value::Null,
        );
    }
    stream += &chunk(
        json!([{"index":0,"delta":{},"finish_reason":choice["finish_reason"]}]),
        Value::Null,
    );
    stream += &chunk(json!([]), full["usage"].clone());
    if !cut {
        stream += "data: [DONE]\n\n";
    }
    stream
}

pub(super) fn script(physical: WireApi, scenario: Scenario) -> Vec<oauth_peer::WireStep> {
    let (path, mut tool, frames): (_, _, fn(bool, bool) -> String) = match physical {
        Responses => (
            "POST /coding/v1/responses",
            responses(true),
            responses_stream,
        ),
        ChatCompletions => ("POST /coding/v1/chat/completions", chat(true), chat_stream),
        _ => unreachable!(),
    };
    let step = |path: &str, mime, body: String| {
        (
            "api.kimi.ai".into(),
            path.into(),
            200,
            mime,
            body.into_bytes(),
        )
    };
    let catalog = json!({"data":[{"id":"model","limit":{"context":65536}}]});
    let mut steps = vec![
        step(
            "GET /coding/v1/models",
            "application/json",
            catalog.to_string(),
        ),
        step(path, "application/json", tool.to_string()),
        step(path, "text/event-stream", frames(true, false)),
    ];
    if let Scenario::StreamedTool { cut } = scenario {
        assert_eq!(physical, ChatCompletions);
        let stream = chat_frames(true, cut, Some("fixture-private-thought"));
        steps.push(step(path, "text/event-stream", stream));
        if cut {
            return steps;
        }
    } else if matches!(scenario, Scenario::Tools) {
        if physical == Responses {
            tool["output"].as_array_mut().unwrap().insert(
                0,
                json!({"type":"reasoning","id":"rs_1","encrypted_content":"fixture-opaque",
                    "summary":[{"type":"summary_text","text":"fixture-private-thought"}]}),
            );
        } else {
            tool["choices"][0]["message"]["reasoning_content"] = json!("fixture-private-thought");
        }
        steps.push(step(path, "application/json", tool.to_string()));
    }
    steps.push(step(
        path,
        "text/event-stream",
        frames(false, matches!(scenario, Scenario::Eof)),
    ));
    steps
}

pub(super) fn streamed_call(events: &str) -> (Value, Option<Value>) {
    let mut call = None;
    let mut arguments = String::new();
    let mut terminal = None;
    let mut stopped = false;
    for data in events.lines().filter_map(|line| line.strip_prefix("data:")) {
        let event: Value = serde_json::from_str(data).unwrap();
        match event["event_type"].as_str().unwrap() {
            "step.start" => {
                assert_eq!(event["index"], 0);
                assert!(call.replace(event["step"].clone()).is_none());
            }
            "step.delta" => {
                assert!(!stopped && call.is_some());
                assert_eq!(event["delta"]["type"], "arguments_delta");
                arguments.push_str(event["delta"]["arguments"].as_str().unwrap());
            }
            "step.stop" => {
                assert!(!stopped);
                stopped = true;
            }
            "interaction.completed" => {
                assert!(stopped);
                assert!(terminal.replace(event["interaction"].clone()).is_none());
            }
            "interaction.created" | "interaction.status_update" | "error" => {}
            _ => panic!("unexpected interaction event"),
        }
    }
    assert_eq!(stopped, terminal.is_some());
    let mut call = call.unwrap();
    call["arguments"] = serde_json::from_str(&arguments).unwrap();
    assert_eq!(call["arguments"], json!({"value":"OK"}));
    (call, terminal)
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn streamed_tool_commits_only_after_terminal_and_settlement() {
    for cut in [false, true] {
        run(
            GeminiInteractions,
            ChatCompletions,
            Scenario::StreamedTool { cut },
        )
        .await;
    }
}

pub(super) fn verify(physical: WireApi, requests: &[oauth_peer::Request]) {
    for req in requests {
        assert!(req.headers.contains("Bearer kimi-ai-fixture"));
        assert!(req.headers.contains("x-msh-device-id:"));
        assert!(!req.headers.contains("client-fixture-dialog"));
        assert!(!req.headers.contains("idempotency-key"));
        assert!(!req.headers.contains("anthropic-version"));
        let payload: Value = serde_json::from_slice(&req.body).unwrap();
        assert_eq!(payload["model"], "model");
        if physical == Responses {
            assert_eq!(payload["max_output_tokens"], 64);
            assert_eq!(payload["store"], false);
            assert!(payload.get("previous_response_id").is_none());
            assert!(payload["input"].is_array() && payload.get("messages").is_none());
        } else {
            assert_eq!(payload["max_completion_tokens"], 64);
            assert!(payload["messages"].is_array() && payload.get("input").is_none());
            if payload["stream"] == true {
                assert_eq!(payload["stream_options"]["include_usage"], true);
            }
        }
    }
    let last: Value = serde_json::from_slice(&requests.last().unwrap().body).unwrap();
    if physical == Responses {
        assert_eq!(last["input"][1]["type"], "reasoning");
        assert_eq!(last["input"][1]["id"], "rs_1");
        assert_eq!(last["input"][1]["encrypted_content"], "fixture-opaque");
        assert_eq!(
            last["input"][1]["summary"][0]["text"],
            "fixture-private-thought"
        );
        assert_eq!(last["input"][2]["call_id"], "call_1");
        assert_eq!(last["input"][3]["type"], "function_call_output");
        assert_eq!(last["input"][3]["call_id"], "call_1");
    } else {
        assert_eq!(
            last["messages"][1]["reasoning_content"],
            "fixture-private-thought"
        );
        assert_eq!(last["messages"][1]["tool_calls"][0]["id"], "call_1");
        assert_eq!(last["messages"][2]["role"], "tool");
        assert_eq!(last["messages"][2]["tool_call_id"], "call_1");
    }
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn messages_to_responses_qualification_tools_and_settlement() {
    run(Messages, Responses, Scenario::Tools).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn messages_to_responses_eof_keeps_confirmed_usage() {
    run(Messages, Responses, Scenario::Eof).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn messages_to_responses_worker_loss_charges_prompt_only() {
    run(Messages, Responses, Scenario::WorkerLoss).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn responses_to_chat_qualification_tools_and_settlement() {
    run(Responses, ChatCompletions, Scenario::Tools).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn responses_to_chat_eof_keeps_confirmed_usage() {
    run(Responses, ChatCompletions, Scenario::Eof).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn responses_to_chat_worker_loss_without_usage_releases_hold() {
    run(Responses, ChatCompletions, Scenario::WorkerLoss).await;
}

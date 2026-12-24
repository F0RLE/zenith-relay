use super::*;
use crate::usage::{ClientCancellationPhase, TransportDiagnostics, WebsocketStreamFailure};

const WAIT: Duration = Duration::from_secs(5);

struct ToolStream {
    events: Vec<Value>,
    call: Value,
}

impl ToolStream {
    fn new(id: &str) -> Self {
        let item = format!("fc_{id}");
        let call = format!("call_{id}");
        let response = format!("resp_{id}");
        let fragments = ["{\"query\":", "\"synthetic\"}"];
        let arguments = fragments.concat();
        let added = json!({"type":"function_call","id":item,"call_id":call,
            "name":"lookup","arguments":"","status":"in_progress"});
        let mut complete = added.clone();
        complete["arguments"] = json!(arguments);
        complete["status"] = json!("completed");
        let lifecycle = json!({"id":response,"object":"response","model":"gpt-test",
            "status":"in_progress","output":[]});
        let mut events = vec![
            json!({"type":"response.created","response":lifecycle}),
            json!({"type":"response.in_progress","response":lifecycle}),
            json!({"type":"response.output_item.added","output_index":0,"item":added}),
        ];
        for delta in fragments {
            events.push(json!({"type":"response.function_call_arguments.delta",
                "response_id":response,"item_id":item,"output_index":0,"delta":delta}));
        }
        events.extend([
            json!({"type":"response.function_call_arguments.done","response_id":response,
                "item_id":item,"output_index":0,"arguments":arguments}),
            json!({"type":"response.output_item.done","output_index":0,"item":complete}),
            json!({"type":"response.completed","response":{"id":response,"object":"response",
                "model":"gpt-test","status":"completed","output":[complete],
                "usage":{"input_tokens":41,"output_tokens":7,"total_tokens":48}}}),
        ]);
        for (sequence, event) in events.iter_mut().enumerate() {
            event["sequence_number"] = json!(sequence);
        }
        Self {
            events,
            call: complete,
        }
    }

    fn response_id(&self) -> &Value {
        &self.events.last().unwrap()["response"]["id"]
    }

    fn result(&self) -> Value {
        json!({"type":"function_call_output","call_id":self.call["call_id"],
            "output":"Synthetic result"})
    }

    fn queue(&self, upstream: &AccessServer, count: usize) {
        let mut wire = Vec::new();
        for event in &self.events[..count] {
            crate::protocol::response_events::append_sse(&mut wire, event);
        }
        crate::poison::mutex(&upstream.state.stream_bodies).push_back(wire);
    }
}

struct Fixture {
    upstream: AccessServer,
    native: AccessServer,
    runtime: Arc<GatewayRuntime>,
    store: Arc<crate::runtime::tests::RecordedResponseAffinityStore>,
    base: String,
    task: tokio::task::JoinHandle<()>,
    events: tokio::sync::mpsc::UnboundedReceiver<crate::UsageEvent>,
}

impl Fixture {
    async fn start() -> Self {
        let upstream = AccessServer::start(json!([]), false).await;
        let native = AccessServer::start(json!([]), false).await;
        upstream
            .state
            .stream_generations
            .store(true, Ordering::SeqCst);
        let (sender, events) = tokio::sync::mpsc::unbounded_channel();
        let mut runtime = runtime(&upstream, &native).await;
        let settings = Arc::get_mut(&mut runtime).unwrap();
        let store = Arc::new(crate::runtime::tests::RecordedResponseAffinityStore::default());
        settings.response_affinity_store = Some(store.clone());
        settings.diagnostics_enabled = || true;
        settings.usage = Arc::new(move |event| {
            let _ = sender.send(event);
        });
        let (base, task) = recovery::gateway(runtime.clone()).await;
        Self {
            upstream,
            native,
            runtime,
            store,
            base,
            task,
            events,
        }
    }

    fn request(&self, client: &reqwest::Client, input: &Value) -> reqwest::RequestBuilder {
        client
            .post(format!("{}/v1/responses", self.base))
            .bearer_auth("local-secret")
            .header("x-codex-session-id", "synthetic-tool-first")
            .json(&json!({"model":"gpt-test","stream":true,"input":input,
            "tools":[{"type":"function","name":"lookup","parameters":{
                "type":"object","properties":{"query":{"type":"string"}}
            }}]}))
    }

    async fn settled(&mut self, sends: usize) -> crate::UsageEvent {
        let event = tokio::time::timeout(WAIT, self.events.recv())
            .await
            .expect("usage settled")
            .unwrap();
        assert!(self.events.try_recv().is_err(), "one usage row per send");
        assert_eq!(event.attempt, 1);
        assert_eq!(event.account_id.as_deref(), Some("synthetic-account-0"));
        assert!(!event.is_request_completion());
        assert_eq!(
            self.upstream
                .state
                .generation_requests
                .load(Ordering::SeqCst),
            sends
        );
        assert_eq!(
            self.native.state.generation_requests.load(Ordering::SeqCst),
            0
        );
        assert!(
            self.runtime
                .candidate_runtime_order()
                .iter()
                .all(|candidate| candidate.in_flight == 0)
        );
        event
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn transport(event: &crate::UsageEvent) -> &TransportDiagnostics {
    event.routing.as_ref().unwrap().transport.as_ref().unwrap()
}

fn initial_input() -> Value {
    json!([{"role":"user","content":"Synthetic input"}])
}

fn decode_sse(text: &str) -> Vec<Value> {
    text.split("\n\n")
        .filter(|frame| !frame.is_empty() && !frame.starts_with(':'))
        .map(|frame| {
            let (kind, data) = frame.split_once("\ndata: ").expect("typed SSE frame");
            let event: Value = serde_json::from_str(data).expect("one JSON object per frame");
            assert_eq!(kind.strip_prefix("event: "), event["type"].as_str());
            event
        })
        .collect()
}

async fn read_tool_start(response: &mut reqwest::Response) -> String {
    tokio::time::timeout(WAIT, async {
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.unwrap() {
            bytes.extend_from_slice(&chunk);
            if let Ok(text) = std::str::from_utf8(&bytes)
                && text.contains("event: response.function_call_arguments.delta\n")
                && text.ends_with("\n\n")
            {
                return text.to_owned();
            }
        }
        panic!("SSE ended before the first tool arguments");
    })
    .await
    .expect("tool events arrive before the upstream terminal")
}

#[tokio::test]
async fn siwc_tool_first_stream_preserves_tool_events_on_fresh_and_reused_sockets() {
    let mut fixture = Fixture::start().await;
    let client = retry_admission::bounded_client();
    let first = ToolStream::new("synthetic_first");
    let second = ToolStream::new("synthetic_second");
    let mut input = initial_input();
    for (index, stream) in [&first, &second].into_iter().enumerate() {
        stream.queue(&fixture.upstream, stream.events.len());
        let gate = Arc::new(Semaphore::new(0));
        crate::poison::mutex(&fixture.upstream.state.stream_gates).push_back(gate.clone());
        let mut response = fixture.request(&client, &input).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["content-type"], "text/event-stream");
        let prefix = read_tool_start(&mut response).await;
        assert_eq!(decode_sse(&prefix), stream.events[..4]);
        assert!(fixture.events.try_recv().is_err());
        // Admission can refresh the previous call's TTL before this terminal.
        let before_terminal = crate::poison::mutex(&fixture.store.upserts).len();
        gate.add_permits(1);
        let wire = prefix + &response.text().await.unwrap();
        assert_eq!(decode_sse(&wire), stream.events);
        let event = fixture.settled(index + 1).await;
        assert!(event.success);
        assert_eq!(event.total_tokens, Some(48));
        let transport = transport(&event);
        assert_eq!(transport.connection_reused, Some(index == 1));
        assert!(transport.websocket_send_to_terminal_ms.unwrap() <= event.latency_ms);
        assert!(transport.pending_socket_timer.is_none());
        let phases = transport.stream_settlement.as_deref().unwrap();
        assert!(phases.route_store_ms.unwrap() <= phases.route_affinity_ms.unwrap());
        assert!(phases.native_replay_ms.unwrap() <= transport.stream_settlement_ms.unwrap());
        assert_eq!(phases.route_store_failed, Some(false));
        // One call_id, its legacy item ID and the response, each with its route.
        assert_eq!(phases.route_store_rows, Some(6));
        {
            let writes = crate::poison::mutex(&fixture.store.upserts);
            let keys: Vec<_> = writes[before_terminal..]
                .iter()
                .filter(|row| row.key.starts_with("tool:") || row.key.starts_with("route:tool:"))
                .map(|row| &row.key)
                .collect();
            assert_eq!(keys.len(), 4);
            assert_eq!(
                keys.iter().collect::<std::collections::HashSet<_>>().len(),
                keys.len()
            );
        }
        assert_eq!(transport.client_cancellation_phase, None);
        assert!(transport.client_first_sse_chunk_ms.is_some());
        let timing = transport.stream_response.as_ref().unwrap();
        assert!(timing.upstream_tool_first_ms.is_some());
        assert!(timing.upstream_reasoning_first_ms.is_none());

        input
            .as_array_mut()
            .unwrap()
            .extend([stream.call.clone(), stream.result()]);
    }
    let frames = crate::poison::mutex(&fixture.upstream.state.websocket_bodies);
    assert_eq!(
        fixture
            .upstream
            .state
            .websocket_requests
            .load(Ordering::SeqCst),
        1
    );
    assert_eq!(frames.len(), 2);
    assert!(frames[0].get("previous_response_id").is_none());
    assert_eq!(&frames[1]["previous_response_id"], first.response_id());
    assert_eq!(frames[1]["input"], json!([first.result()]));
}

#[tokio::test]
async fn siwc_tool_first_client_disconnect_before_handoff_and_after_first_yield() {
    for after_yield in [false, true] {
        let mut fixture = Fixture::start().await;
        let client = reqwest::Client::builder()
            .no_proxy()
            .http1_only()
            .pool_max_idle_per_host(0)
            .build()
            .unwrap();
        let mut input = initial_input();
        let warm = ToolStream::new("synthetic_warm");
        warm.queue(&fixture.upstream, warm.events.len());
        let response = fixture
            .request(&retry_admission::bounded_client(), &input)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        assert_eq!(decode_sse(&response.text().await.unwrap()), warm.events);
        assert!(fixture.settled(1).await.success);
        input
            .as_array_mut()
            .unwrap()
            .extend([warm.call.clone(), warm.result()]);

        let first = ToolStream::new("synthetic_cancel");
        first.queue(
            &fixture.upstream,
            if after_yield { first.events.len() } else { 2 },
        );
        let gate = Arc::new(Semaphore::new(0));
        crate::poison::mutex(&fixture.upstream.state.stream_gates).push_back(gate.clone());
        let send = fixture.request(&client, &input).send();
        if after_yield {
            let mut response = tokio::time::timeout(WAIT, send).await.unwrap().unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                decode_sse(&read_tool_start(&mut response).await),
                first.events[..4]
            );
            drop(response);
        } else {
            let send = tokio::spawn(send);
            tokio::time::timeout(WAIT, async {
                while !crate::poison::mutex(&fixture.upstream.state.stream_gates).is_empty() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("one physical send occurred, with upstream output still blocked");
            assert!(!send.is_finished(), "no 200 before upstream output");
            send.abort();
            assert!(send.await.unwrap_err().is_cancelled());
        }
        drop(client);
        let event = fixture.settled(2).await;
        assert_eq!(event.http_status, 499);
        assert_eq!(
            event.error_category.as_deref(),
            Some(crate::error_codes::CLIENT_CANCELLED)
        );
        assert_eq!(event.upstream_error, None);
        let observed = transport(&event);
        assert_eq!(observed.connection_reused, Some(true));
        assert_eq!(observed.websocket_send_to_terminal_ms, None);
        assert_eq!(observed.websocket_reads, None);
        assert!(
            observed
                .stream_settlement
                .as_ref()
                .is_none_or(|s| s.route_store_rows.is_none())
        );
        assert_eq!(observed.downstream_http_status, after_yield.then_some(200));
        assert_eq!(observed.client_first_sse_chunk_ms.is_some(), after_yield);
        assert_eq!(
            observed.client_cancellation_phase,
            Some(if after_yield {
                ClientCancellationPhase::SseAfterFirstYield
            } else {
                ClientCancellationPhase::BeforeResponseHandoff
            })
        );

        // The old physical send may unwind, but must never replay or leave a
        // pending checkpoint for the next explicit request on this lane.
        gate.add_permits(1);
        let next = ToolStream::new("synthetic_retry_by_client");
        next.queue(&fixture.upstream, next.events.len());
        let response = fixture
            .request(&retry_admission::bounded_client(), &input)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(decode_sse(&response.text().await.unwrap()), next.events);
        let event = fixture.settled(3).await;
        assert_eq!(transport(&event).connection_reused, Some(false));
    }
}

#[tokio::test]
async fn siwc_tool_first_upstream_close_remains_an_upstream_error() {
    for after_output in [false, true] {
        let mut fixture = Fixture::start().await;
        let reply = ToolStream::new("synthetic_peer_close");
        reply.queue(&fixture.upstream, if after_output { 4 } else { 2 });
        let response = fixture
            .request(&retry_admission::bounded_client(), &initial_input())
            .send()
            .await
            .unwrap();
        let status = response.status();
        let wire = response.text().await.unwrap();
        let event = fixture.settled(1).await;
        let transport = transport(&event);
        assert!(!event.success);
        assert_eq!(transport.client_cancellation_phase, None);
        assert_eq!(transport.client_first_sse_chunk_ms.is_some(), after_output);
        let details = event.upstream_error.unwrap();
        assert_eq!(
            details.websocket_stream_failure,
            Some(WebsocketStreamFailure::CloseBeforeTerminal)
        );
        assert_eq!(
            details.websocket_stream_detail,
            Some(crate::usage::WebsocketStreamDetail::CloseNormalOrUnspecified)
        );
        if after_output {
            assert_eq!(status, StatusCode::OK);
            let frames = decode_sse(&wire);
            let (terminal, prefix) = frames.split_last().unwrap();
            assert_eq!(prefix, &reply.events[..4]);
            assert_eq!(terminal["type"], "response.failed");
            assert_eq!(
                terminal["response"]["error"]["code"],
                crate::error_codes::UPSTREAM_STREAM
            );
        } else {
            assert_eq!(status, StatusCode::BAD_GATEWAY);
            assert_eq!(
                event.routing.as_ref().unwrap().attempt_outcome,
                Some(crate::AttemptOutcome::ExecutionUncertain)
            );
        }
    }
}

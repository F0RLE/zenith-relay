use super::{
    text_late_cases::at_status,
    text_stream_fixture::{
        PRIVATE_ERROR, StreamWriter, check, delta, duplicate, qualifier, qualify, read_prefix,
        response_event, submit, usage, wait_for_diagnostic,
    },
    *,
};
use axum::{
    ServiceExt,
    body::{Body, Bytes, to_bytes},
    extract::Request,
    http::StatusCode,
};
use tokio::time::{sleep, timeout};

const SSE: &str = "text/event-stream";

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; exercises a 32-second active stream"]
async fn sse_outlives_the_old_body_deadline_and_replays_an_incomplete_native_item() {
    let f = Fixture::new().await;
    qualify(&f, &qualifier(&f).await, &f.a).await;
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(50))
        .build()
        .unwrap();
    let url = format!("{}/v1/responses", f.server.url);
    let request = |body: &Value| client.post(&url).bearer_auth(&f.bearer).json(body);
    let initial = json!({"model":MODEL,"stream":true,"input":"Draft.","max_output_tokens":100});
    let up = StreamWriter::arm(&f.a, SSE);
    let start = response_event("in_progress", 0, Value::Null);
    up.write(start.clone());
    let mut first = request(&initial)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let id = request_id(&first);
    read_prefix(&mut first, &start).await;
    for n in 1..=4 {
        sleep(Duration::from_secs(8)).await;
        let part = delta(n);
        up.write(part.clone());
        read_prefix(&mut first, &part).await;
    }
    let end = response_event("incomplete", 5, usage(6, 0, 100));
    up.write(end.clone());
    let terminal = first.bytes().await.unwrap();
    assert_eq!(terminal, end);
    let data = std::str::from_utf8(&terminal)
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("data: "))
        .unwrap();
    let event: Value = serde_json::from_str(data).unwrap();
    let item = &event["response"]["output"][0];
    assert_eq!(item["status"], "incomplete");
    let first_receipt = at_status(&f, id).await;
    assert_eq!(first_receipt["execution"], "incomplete");
    assert_eq!(first_receipt["basis"], "provider_final");

    let history = json!({"model":MODEL,"stream":true,"max_output_tokens":100,"input":[
        {"role":"user","content":"Draft."}, item, {"role":"user","content":"Finish."}
    ]});
    let mut expected = history.clone();
    expected["store"] = json!(false);
    let next = StreamWriter::arm_for(&f.a, SSE, Some(expected));
    let completed = response_event("completed", 1, usage(8, 0, 2));
    next.write(start.clone());
    next.write(completed.clone());
    let response = request(&history)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let id = request_id(&response);
    assert_eq!(
        response.bytes().await.unwrap(),
        [start.as_ref(), completed.as_ref()].concat()
    );
    assert_eq!(at_status(&f, id).await["execution"], "completed");
    assert_eq!(f.sends(), (3, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn responses_history_keeps_native_json_and_reports_unpriced_cache_writes() {
    let f = Fixture::new().await;
    let mut body = json!({
        "model":MODEL,"max_output_tokens":100,"instructions":"Be brief.",
        "input":[
            {"role":"user","content":"Hello."},
            {"role":"assistant","content":"Ready ✓","phase":"final_answer"},
            {"role":"user","content":[{"type":"input_text","text":"Continue."}]}
        ]
    });
    let send = |body: &Value| {
        f.http
            .post(format!("{}/v1/responses", f.server.url))
            .bearer_auth(&f.bearer)
            .json(body)
            .send()
    };
    let response = send(&body).await.unwrap().error_for_status().unwrap();
    let id = request_id(&response);
    assert_eq!(
        response.json::<Value>().await.unwrap()["usage"]["input_tokens_details"]["cache_write_tokens"],
        70
    );
    let receipt = at_status(&f, id).await;
    assert_eq!(receipt["execution"], "completed");
    assert_eq!(receipt["accounting"], "pending");
    assert_eq!(receipt["output_tokens"], "2");
    assert!(receipt["input_tokens"].is_null() && receipt["charge_micro_usd"].is_null());
    assert_eq!(
        receipt["cache_write_usage"],
        json!({
            "state":"unpriced","write_tokens":"70","by_ttl":{"30m":"30","12h":"40"},
            "input_tokens":"120","cached_tokens":"40","ordinary_tokens":"10"
        })
    );

    body["previous_response_id"] = json!("resp_external");
    assert_eq!(send(&body).await.unwrap().status(), 400);
    body.as_object_mut()
        .unwrap()
        .shift_remove("previous_response_id");
    body["instructions"] = json!("x".repeat(1100));
    assert_eq!(send(&body).await.unwrap().status(), 403);
    let (a, b) = f.sends();
    assert_eq!(a + b, 1);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn responses_sse_cache_write_invalidates_an_earlier_billable_input_snapshot() {
    let f = Fixture::new().await;
    let q = qualifier(&f).await;
    let op = qualify(&f, &q, &f.a).await;
    check(&f, &q, op, f.a.item).await.unwrap();

    let writer = StreamWriter::arm(&f.a, SSE);
    let first = response_event("in_progress", 0, usage(1000, 120, 1));
    writer.write(first.clone());
    let mut response = submit(&f, "cache-late")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let id = request_id(&response);
    read_prefix(&mut response, &first).await;
    assert_eq!(at_status(&f, id).await["input_tokens"], "1000");

    let mut written = usage(1000, 120, 2);
    written["input_tokens_details"]
        .as_object_mut()
        .unwrap()
        .extend([
            ("cache_write_tokens".into(), json!(800)),
            (
                "cache_write_tokens_details".into(),
                json!({"ttl_30m_tokens":100,"ttl_12h_tokens":700}),
            ),
        ]);
    let next = response_event("in_progress", 1, written);
    writer.write(next.clone());
    read_prefix(&mut response, &next).await;
    let partial = at_status(&f, id).await;
    assert_eq!(partial["cache_write_usage"]["ordinary_tokens"], "80");
    assert_eq!(
        partial["cache_write_usage"]["by_ttl"],
        json!({"30m":"100","12h":"700"})
    );
    assert!(partial["input_tokens"].is_null() && partial["cached_tokens"].is_null());

    for (sequence, counters) in [
        (2, json!({"cached_tokens":120,"cache_write_tokens":800})),
        (3, json!({"cached_tokens":120,"cache_write_tokens":801})),
        (4, json!({"cached_tokens":120,"cache_write_tokens":900})),
    ] {
        let mut update = usage(1000, 120, 3);
        update["input_tokens_details"] = counters;
        let frame = response_event("in_progress", sequence, update);
        writer.write(frame.clone());
        read_prefix(&mut response, &frame).await;
        assert_eq!(
            at_status(&f, id).await["cache_write_usage"],
            partial["cache_write_usage"]
        );
    }
    for (field, value) in [
        ("by_ttl", json!("30m")),
        ("by_ttl", json!({"30m":"100","1h":"700"})),
        ("write_tokens", json!("9999999999999999999")),
        ("ordinary_tokens", json!("81")),
        ("extra", json!("unexpected")),
    ] {
        let mut bad = partial["cache_write_usage"].clone();
        bad[field] = value;
        let rejected = sqlx::query(
            "UPDATE relay_hosted.text_cache_evidence SET snapshot=$1 WHERE request_id=$2",
        )
        .bind(bad)
        .bind(id)
        .execute(&f.admin)
        .await
        .unwrap_err();
        assert!(rejected.as_database_error().unwrap().is_check_violation());
    }

    let end = response_event("completed", 5, usage(1000, 120, 5));
    writer.write(end.clone());
    drop(writer);
    assert_eq!(response.bytes().await.unwrap(), end);
    let receipt = at_status(&f, id).await;
    assert_eq!(receipt["cache_write_usage"], partial["cache_write_usage"]);
    assert_eq!(receipt["execution"], "completed");
    assert_eq!(receipt["output_tokens"], "5");
    assert!(receipt["input_tokens"].is_null() && receipt["charge_micro_usd"].is_null());

    wait_for_close_deadline(&f, &[id]).await;
    assert_eq!(inference::reconcile_due(&f.worker).await.unwrap(), 1);
    assert_eq!(inference::reconcile_due(&f.worker).await.unwrap(), 0);
    let closed = at_status(&f, id).await;
    assert_eq!(closed["basis"], "provider_partial");
    assert_eq!(closed["charge_micro_usd"], "25");
    assert_eq!(closed["cache_write_usage"], partial["cache_write_usage"]);
    payment::assert_wallet(&f.admin, f.space, CREDIT - 25, 3).await;
}

async fn call(
    app: &mut impl ServiceExt<Request, Response = Response, Error = std::convert::Infallible>,
    request: Request,
) -> Response {
    app.call(request).await.unwrap()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn json_terminal_settles_even_if_the_caller_disconnects_during_capture() {
    let f = Fixture::new().await;
    let mut app = inference::router(
        f.worker.clone(),
        &f.origin,
        f.vault.clone(),
        OutboundPolicy::default(),
        fixture_worker(&f.origin),
    )
    .await
    .unwrap();
    let request = Request::post("/v1/responses")
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {}", f.bearer))
        .header("idempotency-key", "cancel-after-json-terminal")
        .body(Body::from(
            json!({"model":MODEL,"input":"x".repeat(1000),"max_output_tokens":100,"stream":false})
                .to_string(),
        ))
        .unwrap();

    let mut lock = f.admin.begin().await.unwrap();
    // Let the capture function check for prior evidence, then block its insert.
    sqlx::query("LOCK TABLE relay_hosted.text_terminal_evidence IN SHARE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    let reply = tokio::spawn(async move { call(&mut app, request).await });
    timeout(Duration::from_secs(2), async {
        while !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM pg_locks WHERE relation =
             'relay_hosted.text_terminal_evidence'::regclass
             AND mode = 'RowExclusiveLock' AND NOT granted)",
        )
        .fetch_one(&f.admin)
        .await
        .unwrap()
        {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("provider terminal reached the evidence write");
    reply.abort();
    assert!(reply.await.unwrap_err().is_cancelled());
    lock.commit().await.unwrap();

    // The caller received no headers. Recover the ID using the same operation
    // and body (omitted stream and explicit false are equivalent).
    let replay = f
        .submit("cancel-after-json-terminal", 1000, 100)
        .send()
        .await
        .unwrap();
    assert_eq!(replay.status(), 409);
    assert_eq!(replay.headers()["x-should-retry"], "false");
    let rid = request_id(&replay);
    let conflict = replay.json::<Value>().await.unwrap();
    assert!(matches!(
        conflict["error"]["code"].as_str(),
        Some("relay_request_in_progress" | "relay_request_result_unavailable")
    ));
    assert!(conflict.get("output").is_none());
    let receipt = timeout(Duration::from_secs(2), async {
        loop {
            let status = at_status(&f, rid).await;
            if status["accounting"] == "settled" {
                return status;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the terminal settled without an HTTP receiver");
    assert_eq!(receipt["execution"], "completed");
    assert_eq!(receipt["basis"], "provider_final");
    assert_eq!(receipt["total_tokens"], "1100");
    let (a, b) = f.sends();
    assert_eq!(a + b, 1);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn sse_requires_its_own_check_streams_original_bytes_and_charges_once() {
    let f = Fixture::new().await;
    assert!(f.listed().await);
    let no_stream = submit(&f, "native-stream").send().await.unwrap();
    assert_eq!(no_stream.status(), 403);
    assert!(!no_stream.headers().contains_key("x-request-id"));
    assert_eq!(f.sends(), (0, 0));
    payment::assert_wallet(&f.admin, f.space, CREDIT, 1).await;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM relay_hosted.text_requests")
            .fetch_one(&f.admin)
            .await
            .unwrap(),
        0
    );

    let q = qualifier(&f).await;
    let op = qualify(&f, &q, &f.a).await;
    check(&f, &q, op, f.a.item).await.unwrap();
    assert!(check(&f, &q, Uuid::new_v4(), f.a.item).await.is_err());
    assert_eq!(f.sends(), (1, 0), "the qualifier did not repeat the check");

    let upstream = StreamWriter::arm(&f.a, SSE);
    let preamble = b": fixture\r\nid: sample\r\nretry: 500\r\n\r\n";
    let created = response_event("in_progress", 0, Value::Null);
    upstream.write(preamble.as_slice());
    upstream.write(created.clone());
    let mut response = submit(&f, "native-stream").send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["content-type"], SSE);
    assert_eq!(response.headers()["x-accel-buffering"], "no");
    let request = request_id(&response);
    read_prefix(&mut response, &[preamble.as_slice(), &created].concat()).await;

    let bytes = delta(10);
    let middle = bytes.windows(3).position(|s| s == "✓".as_bytes()).unwrap() + 1;
    upstream.write(bytes.slice(..middle));
    sleep(Duration::from_millis(15)).await;
    upstream.write(bytes.slice(middle..));
    read_prefix(&mut response, &bytes).await;
    let running = at_status(&f, request).await;
    assert_eq!(running["execution"], "dispatched");
    assert_eq!(running["hold_micro_usd"], "3500");
    assert!(running["charge_micro_usd"].is_null());
    assert!(source_busy(&f, f.a.id).await);
    duplicate(&f, "native-stream", request, "relay_request_in_progress").await;
    let conflict = f.submit("native-stream", 1000, 100).send().await.unwrap();
    assert_eq!(conflict.status(), 409);
    assert!(!conflict.headers().contains_key("x-request-id"));
    assert_eq!(
        conflict.json::<Value>().await.unwrap()["error"]["code"],
        "relay_idempotency_conflict"
    );

    let end = response_event("completed", 11, usage(1000, 100, 20));
    upstream.write([end.as_ref(), end.as_ref(), b"data: [DONE]\r\n\r\n"].concat());
    assert_eq!(response.bytes().await.unwrap(), end);
    upstream.cancelled().await;
    assert!(!source_busy(&f, f.a.id).await);
    verify_receipt(&f.admin, request, f.a.item, 2840, 2300, "1900").await;
    payment::assert_wallet(&f.admin, f.space, CREDIT - 2840, 3).await;
    let receipt = at_status(&f, request).await;
    assert_eq!(receipt["execution"], "completed");
    assert_eq!(receipt["basis"], "provider_final");
    assert_eq!(receipt["total_tokens"], "1020");
    let elapsed: i32 = sqlx::query_scalar(
        "SELECT elapsed_ms FROM relay_hosted.text_completion_timings WHERE request_id=$1",
    )
    .bind(request)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert!((15..=90_000).contains(&elapsed));
    duplicate(
        &f,
        "native-stream",
        request,
        "relay_request_result_unavailable",
    )
    .await;
    assert_eq!(f.sends(), (2, 0), "cheaper JSON-only supply did not send");
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn settled_stream_releases_supply_even_if_the_client_has_not_read_the_body() {
    let f = Fixture::new().await;
    qualify(&f, &qualifier(&f).await, &f.a).await;
    limit(&f.admin, f.b.id, Some(0)).await;
    let mut app = inference::router(
        f.worker.clone(),
        &f.origin,
        f.vault.clone(),
        OutboundPolicy::default(),
        fixture_worker(&f.origin),
    )
    .await
    .unwrap();
    let request = |op, stream| {
        Request::post("/v1/responses")
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {}", f.bearer))
            .header("idempotency-key", op)
            .body(Body::from(
                json!({"model":MODEL,"input":"x".repeat(1000),"max_output_tokens":100,"stream":stream})
                    .to_string(),
            ))
            .unwrap()
    };
    let upstream = StreamWriter::arm(&f.a, SSE);
    let created = response_event("in_progress", 0, Value::Null);
    let terminal = response_event("completed", 1, usage(1000, 100, 20));
    upstream.write(created.clone());
    upstream.write(terminal.clone());
    // Keep the one-frame delivery buffer full without relying on TCP buffering.
    let reply = call(&mut app, request("unread-stream", true)).await;
    assert_eq!(reply.status(), 200);
    let rid = reply.headers()["x-request-id"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    timeout(Duration::from_secs(2), async {
        while at_status(&f, rid).await["accounting"] != "settled" {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("terminal accounting is independent of delivery");

    let next = timeout(
        Duration::from_secs(2),
        call(&mut app, request("after-unread-stream", false)),
    )
    .await
    .expect("a settled stream must no longer occupy the supplier");
    assert_eq!(next.status(), 200);
    assert_eq!(f.sends(), (3, 0));
    assert_eq!(
        to_bytes(reply.into_body(), 4096).await.unwrap(),
        [created.as_ref(), terminal.as_ref()].concat()
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn sse_distinguishes_incomplete_failed_and_invalid_upstream_responses() {
    let f = Fixture::new().await;
    let q = qualifier(&f).await;
    let invalid = StreamWriter::arm(&f.b, SSE);
    invalid.write(response_event("in_progress", 0, Value::Null));
    invalid.write(delta(1));
    invalid.write(response_event(
        "completed",
        2,
        json!({"input_tokens":9,"output_tokens":2}),
    ));
    let op = Uuid::new_v4();
    assert!(check(&f, &q, op, f.b.item).await.is_err());
    assert!(check(&f, &q, op, f.b.item).await.is_err());
    assert_eq!(
        submit(&f, "failed-probe").send().await.unwrap().status(),
        403
    );
    assert_eq!(f.sends(), (0, 1));
    payment::assert_wallet(&f.admin, f.space, CREDIT, 1).await;
    qualify(&f, &q, &f.a).await;

    for (state, charge, purchase) in [("incomplete", 3240, "2140"), ("failed", 2765, "1855")] {
        let up = StreamWriter::arm(&f.a, SSE);
        let mut response = submit(&f, state).send().await.unwrap();
        let id = request_id(&response);
        let start = response_event("in_progress", 0, Value::Null);
        up.write(start.clone());
        up.write(delta(10));
        read_prefix(&mut response, &[start.as_ref(), &delta(10)].concat()).await;
        let end = response_event(
            state,
            11,
            usage(1000, 100, if state == "failed" { 5 } else { 100 }),
        );
        up.write(end.clone());
        let rest = response.bytes().await.unwrap();
        if state == "incomplete" {
            assert_eq!(rest, end);
        } else {
            assert_error(&rest, "relay_upstream_failed", 12);
            assert!(!String::from_utf8_lossy(&rest).contains(PRIVATE_ERROR));
            wait_for_diagnostic(&f, id, "upstream_terminal").await;
        }
        verify_receipt(&f.admin, id, f.a.item, charge, 2300, purchase).await;
        assert_eq!(at_status(&f, id).await["execution"], state);
        assert!(
            !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM relay_hosted.text_completion_timings WHERE request_id=$1)",
            )
            .bind(id)
            .fetch_one(&f.admin)
            .await
            .unwrap()
        );
    }

    let _wrong_mime = StreamWriter::arm(&f.a, "application/json");
    let refused = submit(&f, "wrong-mime").send().await.unwrap();
    assert_eq!(refused.status(), 503);
    let rid = request_id(&refused);
    assert_eq!(
        refused.json::<Value>().await.unwrap()["error"]["code"],
        "relay_outcome_pending"
    );
    assert!(at_status(&f, rid).await["charge_micro_usd"].is_null());
    wait_for_diagnostic(&f, rid, "adapter_upstream_stream_invalid").await;
    duplicate(&f, "wrong-mime", rid, "relay_request_in_progress").await;
    assert_eq!(f.sends(), (4, 1));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; exercises the upstream idle limit"]
async fn sse_foreign_terminal_and_idle_upstream_leave_the_attempt_uncertain() {
    let f = Fixture::new().await;
    let q = qualifier(&f).await;
    qualify(&f, &q, &f.a).await;
    qualify(&f, &q, &f.b).await;
    for (op, source, code) in [
        ("foreign-terminal", &f.b, "adapter_upstream_stream_invalid"),
        ("idle-upstream", &f.a, "upstream_transport_timeout"),
    ] {
        let writer = StreamWriter::arm(source, SSE);
        let mut reply = submit(&f, op)
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .unwrap();
        let request = request_id(&reply);
        let start = response_event("in_progress", 0, Value::Null);
        writer.write(start.clone());
        writer.write(delta(1));
        read_prefix(&mut reply, &[start.as_ref(), &delta(1)].concat()).await;
        if op == "foreign-terminal" {
            let end = response_event("completed", 2, usage(1000, 100, 20));
            writer.write(
                std::str::from_utf8(&end)
                    .unwrap()
                    .replace(MODEL, "other-model"),
            );
        }
        let body = timeout(Duration::from_secs(15), reply.bytes())
            .await
            .expect("worker did not bound the upstream read")
            .unwrap();
        if code == "upstream_transport_timeout" {
            assert_error_message(
                &body,
                "relay_outcome_pending",
                2,
                "The wait for a response timed out. The request may have run. Check its status before resending.",
            );
        } else {
            assert_error(&body, "relay_outcome_pending", 2);
        }
        writer.cancelled().await;
        let receipt = at_status(&f, request).await;
        assert_eq!(receipt["execution"], "uncertain");
        assert!(receipt["charge_micro_usd"].is_null());
        wait_for_diagnostic(&f, request, code).await;
        duplicate(&f, op, request, "relay_request_in_progress").await;
    }
    assert_eq!(f.sends(), (2, 2));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn sse_setup_or_tool_interruption_never_reopens_a_claim() {
    for (op, tool) in [("setup-only", false), ("tool-start", true)] {
        let f = Fixture::new().await;
        qualify(&f, &qualifier(&f).await, &f.a).await;
        let upstream = StreamWriter::arm(&f.a, SSE);
        let mut reply = submit(&f, op).send().await.unwrap();
        assert_eq!(reply.status(), StatusCode::OK);
        let rid = request_id(&reply);
        let mut prefix = vec![
            response_event("in_progress", 0, Value::Null),
            response_event("in_progress", 1, Value::Null),
        ];
        if tool {
            prefix.push(super::text_stream_fixture::event(
                "response.output_item.added",
                2,
                json!({"output_index":0,"item":{"type":"function_call","name":"echo",
                    "id":"tool_fixture","call_id":"call_fixture","arguments":""}}),
            ));
        }
        for frame in &prefix {
            upstream.write(frame.clone());
        }
        read_prefix(&mut reply, &prefix.concat()).await;
        upstream.interrupt_read();
        assert_error(
            &reply.bytes().await.unwrap(),
            "relay_outcome_pending",
            prefix.len() as u64,
        );
        duplicate(&f, op, rid, "relay_request_in_progress").await;
        let receipt = at_status(&f, rid).await;
        assert_eq!(receipt["execution"], "uncertain");
        assert!(receipt["charge_micro_usd"].is_null());
        assert_eq!(f.sends(), (2, 0)); // qualifier plus one customer dispatch
        let metrics = f
            .http
            .get(format!("{}/metrics", f.server.url))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .text()
            .await
            .unwrap();
        let expected = u8::from(!tool);
        assert!(metrics.lines().any(|line| {
            line == format!("relay_hosted_text_sse_setup_interruptions_total {expected}")
        }));
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn sse_transport_error_after_output_is_not_a_graceful_eof() {
    let f = Fixture::new().await;
    qualify(&f, &qualifier(&f).await, &f.a).await;
    let upstream = StreamWriter::arm(&f.a, SSE);
    let mut reply = submit(&f, "interrupted-body").send().await.unwrap();
    let rid = request_id(&reply);
    let start = response_event("in_progress", 0, Value::Null);
    upstream.write(start.clone());
    upstream.write(delta(1));
    read_prefix(&mut reply, &[start.as_ref(), &delta(1)].concat()).await;
    upstream.interrupt_read();
    assert_error(&reply.bytes().await.unwrap(), "relay_outcome_pending", 2);
    wait_for_diagnostic(&f, rid, "upstream_transport_body").await;
    let receipt = at_status(&f, rid).await;
    assert_eq!(receipt["execution"], "uncertain");
    assert!(receipt["charge_micro_usd"].is_null());
    duplicate(&f, "interrupted-body", rid, "relay_request_in_progress").await;
    assert_eq!(f.sends(), (2, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; waits for the saved request deadlines"]
async fn sse_eof_and_disconnect_close_only_at_the_saved_deadline() {
    let f = Fixture::new().await;
    let q = qualifier(&f).await;
    qualify(&f, &q, &f.a).await;
    qualify(&f, &q, &f.b).await;

    let eof = StreamWriter::arm(&f.b, SSE);
    let mut reply = submit(&f, "partial-eof").send().await.unwrap();
    let partial = request_id(&reply);
    let snapshots = [
        response_event(
            "in_progress",
            0,
            json!({"input_tokens":1000,"input_tokens_details":{"cached_tokens":100}}),
        ),
        response_event("in_progress", 1, json!({"output_tokens":9})),
        response_event("in_progress", 2, usage(1, 0, 10)),
        response_event("in_progress", 3, usage(1000, 120, 7)),
        response_event(
            "in_progress",
            4,
            json!({"input_tokens":1000,"output_tokens":8}),
        ),
        delta(5),
    ];
    for bytes in &snapshots {
        eof.write(bytes.clone());
    }
    read_prefix(&mut reply, &snapshots.as_slice().concat()).await;
    drop(eof);
    assert_error(&reply.bytes().await.unwrap(), "relay_outcome_pending", 6);
    let receipt = at_status(&f, partial).await;
    assert_eq!(receipt["execution"], "uncertain");
    assert_eq!(receipt["input_tokens"], "1000");
    assert_eq!(receipt["cached_tokens"], "120");
    assert_eq!(receipt["output_tokens"], "10");
    assert!(receipt["charge_micro_usd"].is_null());
    assert!(source_busy(&f, f.b.id).await);
    wait_for_diagnostic(&f, partial, "hosted_terminal_missing").await;

    let writer = StreamWriter::arm(&f.a, SSE);
    let mut reply = submit(&f, "disconnect").send().await.unwrap();
    let waived = request_id(&reply);
    let start = response_event("in_progress", 0, Value::Null);
    writer.write(start.clone());
    writer.write(delta(1));
    read_prefix(&mut reply, &[start.as_ref(), &delta(1)].concat()).await;
    drop(reply);
    writer.cancelled().await;
    assert!(source_busy(&f, f.a.id).await);
    wait_for_diagnostic(&f, waived, "hosted_delivery_closed").await;
    assert_eq!(inference::reconcile_due(&f.worker).await.unwrap(), 0);
    duplicate(&f, "disconnect", waived, "relay_request_in_progress").await;
    wait_for_close_deadline(&f, &[partial, waived]).await;
    assert_eq!(inference::reconcile_due(&f.worker).await.unwrap(), 2);
    assert_eq!(inference::reconcile_due(&f.worker).await.unwrap(), 0);

    let receipt = at_status(&f, partial).await;
    assert_eq!(receipt["execution"], "uncertain");
    assert_eq!(receipt["basis"], "provider_partial");
    assert_eq!(receipt["charge_micro_usd"], "2738");
    let receipt = at_status(&f, waived).await;
    assert_eq!(receipt["execution"], "uncertain");
    assert_eq!(receipt["basis"], "policy_waiver");
    assert!(receipt["input_tokens"].is_null() && receipt["output_tokens"].is_null());
    assert_eq!(receipt["charge_micro_usd"], "0");
    payment::assert_wallet(&f.admin, f.space, CREDIT - 2738, 5).await;
    for (source, bound) in [(&f.a, "2300"), (&f.b, "1600")] {
        assert!(!source_busy(&f, source.id).await);
        let period: (String, String) = sqlx::query_as(
            "SELECT accounted_micro_usd::text,outstanding_micro_usd::text
             FROM relay_hosted.text_purchase_periods WHERE source_id=$1",
        )
        .bind(source.id)
        .fetch_one(&f.admin)
        .await
        .unwrap();
        assert_eq!(period, ("0".into(), bound.into()));
    }
    let terminals: i64 =
        sqlx::query_scalar("SELECT count(*) FROM relay_hosted.text_terminal_evidence")
            .fetch_one(&f.admin)
            .await
            .unwrap();
    assert_eq!(
        terminals, 0,
        "neither EOF nor cancellation is a provider terminal"
    );
    assert_eq!(f.sends(), (2, 2));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn sse_terminal_survives_accounting_timeout_and_restart_without_replay() {
    let mut f = Fixture::new().await;
    qualify(&f, &qualifier(&f).await, &f.a).await;
    let up = StreamWriter::arm(&f.a, SSE);
    let mut reply = submit(&f, "stream-wallet-lock").send().await.unwrap();
    let rid = request_id(&reply);
    let created = response_event("in_progress", 0, Value::Null);
    up.write(created.clone());
    up.write(delta(1));
    read_prefix(&mut reply, &[created.as_ref(), &delta(1)].concat()).await;
    let mut wallet = f.admin.begin().await.unwrap();
    sqlx::query("SELECT FROM relay_hosted.wallets WHERE workspace_id=$1 FOR NO KEY UPDATE")
        .bind(f.space)
        .execute(&mut *wallet)
        .await
        .unwrap();
    up.write(response_event("completed", 2, usage(1000, 100, 20)));
    assert_error(&reply.bytes().await.unwrap(), "relay_outcome_pending", 3);
    let row: (String, i64, bool, bool, Option<i64>) = sqlx::query_as(
        "SELECT e.outcome,e.output_tokens,e.observed_at<r.close_by,e.applied_at IS NULL,r.charged
         FROM relay_hosted.text_requests r JOIN relay_hosted.text_terminal_evidence e ON e.request_id=r.id
         WHERE r.id=$1",
    )
    .bind(rid).fetch_one(&mut *wallet).await.unwrap();
    assert_eq!(row, ("completed".into(), 20, true, true, None));
    wallet.rollback().await.unwrap();
    up.cancelled().await;
    wait_for_diagnostic(&f, rid, "hosted_settlement_deferred").await;

    f.restart().await;
    assert_eq!(inference::reconcile_due(&f.worker).await.unwrap(), 1);
    assert_eq!(inference::reconcile_due(&f.worker).await.unwrap(), 0);
    verify_receipt(&f.admin, rid, f.a.item, 2840, 2300, "1900").await;
    payment::assert_wallet(&f.admin, f.space, CREDIT - 2840, 3).await;
    duplicate(
        &f,
        "stream-wallet-lock",
        rid,
        "relay_request_result_unavailable",
    )
    .await;
    assert_eq!(f.sends(), (2, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn sse_diagnostic_write_failure_does_not_change_terminal_or_journal() {
    let f = Fixture::new().await;
    qualify(&f, &qualifier(&f).await, &f.a).await;
    // Break only the optional write after the worker has started.
    sqlx::query(
        "REVOKE EXECUTE ON FUNCTION relay_hosted.record_request_diagnostic(uuid,uuid,uuid,text,smallint,bigint)
         FROM route_worker",
    )
    .execute(&f.admin)
    .await
    .unwrap();
    let denied = sqlx::query(
        "SELECT relay_hosted.record_request_diagnostic(NULL,NULL,NULL,'upstream_terminal',NULL,NULL)",
    )
    .execute(&f.worker)
    .await
    .unwrap_err();
    assert_eq!(
        denied.as_database_error().unwrap().code().as_deref(),
        Some("42501")
    );

    let up = StreamWriter::arm(&f.a, SSE);
    let mut reply = submit(&f, "diagnostic-unavailable").send().await.unwrap();
    assert_eq!(reply.status(), 200);
    let rid = request_id(&reply);
    let start = response_event("in_progress", 0, Value::Null);
    up.write(start.clone());
    up.write(delta(1));
    read_prefix(&mut reply, &[start.as_ref(), &delta(1)].concat()).await;
    up.write(response_event("failed", 2, usage(1000, 100, 5)));
    assert_error(&reply.bytes().await.unwrap(), "relay_upstream_failed", 3);
    up.cancelled().await;
    let metrics = worker_metrics_cases::scrape(&f, &f.server.url).await;
    let reason = if worker_metrics_cases::writes_paused(&metrics) {
        "paused"
    } else {
        "unconfirmed"
    };
    worker_metrics_cases::wait_incomplete(&f, &f.server.url, reason, 1).await;
    let recorded: (String, bool, i64) = sqlx::query_as(
        "SELECT t.outcome,t.applied_at IS NOT NULL,
           (SELECT count(*) FROM relay_hosted.request_diagnostics d WHERE d.request_id=t.request_id)
         FROM relay_hosted.text_terminal_evidence t WHERE t.request_id=$1",
    )
    .bind(rid)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(recorded, ("failed".into(), true, 0));
    verify_receipt(&f.admin, rid, f.a.item, 2765, 2300, "1855").await;
    payment::assert_wallet(&f.admin, f.space, CREDIT - 2765, 3).await;
    duplicate(
        &f,
        "diagnostic-unavailable",
        rid,
        "relay_request_result_unavailable",
    )
    .await;
    assert_eq!(f.sends(), (2, 0));
}

pub(super) fn assert_error(bytes: &Bytes, code: &str, sequence: u64) {
    let message = match code {
        "relay_outcome_pending" => {
            "The request may have run. Check its status before resending it to avoid duplicate work or charges."
        }
        "relay_upstream_failed" => {
            "The service reported a failed response. Treat any output as partial and check the request status."
        }
        _ => panic!("unexpected terminal code {code}"),
    };
    assert_error_message(bytes, code, sequence, message);
}

fn assert_error_message(bytes: &Bytes, code: &str, sequence: u64, message: &str) {
    let data = std::str::from_utf8(bytes)
        .unwrap()
        .strip_prefix("event: error\ndata: ")
        .unwrap()
        .strip_suffix("\n\n")
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(data).unwrap(),
        json!({"type":"error","code":code,"message":message,"param":null,"sequence_number":sequence})
    );
}

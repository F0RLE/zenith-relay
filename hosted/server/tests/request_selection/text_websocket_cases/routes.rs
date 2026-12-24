//! Only the loopback qualification listener accepts customer WebSockets.
use super::*;
use crate::statement_metrics::routes as control;
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Transport {
    Sse,
    Native,
    Continue,
}

async fn measure(socket: &mut Client, transport: Transport) -> control::Series {
    let mut series = control::Series::default();
    let mut parent = None;
    for n in 0..control::STARTS {
        let mut request = turn(&format!("route-{n}"));
        if transport == Transport::Sse {
            request["input"] = control::input(n, control::INPUT).into();
        } else {
            // Even the final continuation must fit this offer's input bound.
            request["input"] = control::input(n, 16).into();
            request["max_output_tokens"] = 4.into();
            if let Some(id) = parent.take() {
                request["previous_response_id"] = id;
            }
        }
        let start = Instant::now();
        send(socket, &request).await;
        let created = event(socket, "response.created").await;
        let delta = if transport == Transport::Sse {
            let part = event(socket, "response.output_text.delta").await;
            let at = start.elapsed();
            assert_eq!(part["delta"], "OK ✓");
            Some(at)
        } else {
            // Native fixture sends no text until the terminal.
            None
        };
        let done = event(socket, "response.completed").await;
        let elapsed = start.elapsed();
        let response = &done["response"];
        assert_eq!(relay_id(&done), relay_id(&created));
        assert_eq!(response["id"], created["response"]["id"]);
        assert!(response["id"].is_string());
        assert_eq!(response["status"], "completed");
        assert_eq!(response["model"], MODEL);
        let text = if delta.is_some() { "OK ✓" } else { "Ready." };
        assert_eq!(response["output"][0]["content"][0]["text"], text);
        if transport == Transport::Continue {
            parent = Some(response["id"].clone());
        }
        series.turn(relay_id(&done), delta.unwrap_or(elapsed), elapsed);
    }
    series
}

async fn run(proxied: bool, transport: Transport) {
    println!("loopback ws transport={transport:?} proxied={proxied}");
    // A native reservation includes the whole create frame plus the
    // verified parent's retained tokens, not a chain of earlier allowances.
    let path = control::ApiPath::new(proxied, true, 8192).await;
    let f = &path.f;
    let (source, peer) = path.ends();
    let server = websocket_listener(
        f,
        inference::WorkerOptions {
            websocket_qualification: true,
            ..fixture_worker(ORIGIN)
        },
    )
    .await;
    let mut client = if transport == Transport::Sse {
        connect_async(handshake(&server, Some(&f.bearer)))
            .await
            .unwrap()
            .0
    } else {
        websocket_fixture::qualify(f, source.item, 1, "0 seconds", "10 minutes").await;
        native::connect(f, &server).await
    };
    let series = measure(&mut client, transport).await;
    assert_eq!(server.bytes.accepted(), 1);
    if transport == Transport::Sse {
        return path.verify_http(series, true).await;
    }
    path.check_path();
    assert_eq!(
        peer.provider.sends.load(SeqCst),
        1,
        "only SSE qualification"
    );
    let ws = &peer.provider.websocket;
    let continuing = transport == Transport::Continue;
    let expected = if continuing { 1 } else { control::STARTS };
    assert_eq!(ws.upgraded.load(SeqCst), expected);
    let mut bounds = Vec::new();
    {
        let writes = ws.writes.lock().unwrap();
        assert_eq!(writes.len(), control::STARTS);
        let mut parent = 0;
        for (n, (socket, body)) in writes.iter().enumerate() {
            assert_eq!(*socket, if continuing { 0 } else { n });
            assert_eq!(body["input"], control::input(n, 16));
            assert_eq!(
                body["previous_response_id"].is_string(),
                continuing && n > 0
            );
            let bound = parent + serde_json::to_vec(body).unwrap().len() as i32;
            bounds.push(bound);
            if continuing {
                parent = 16 + 4; // Exact supplier input (including 14 cached) and output.
            }
        }
    }
    let stored: Vec<i32> = sqlx::query_scalar(
        "SELECT input_bound FROM relay_hosted.text_requests WHERE workspace_id=$1 ORDER BY started_at",
    )
    .bind(f.space)
    .fetch_all(&f.admin)
    .await
    .unwrap();
    assert_eq!(stored, bounds);
    println!(
        "first_bound={} last_bound={} first_turn_above_1000={:?}",
        bounds[0],
        bounds.last().unwrap(),
        bounds.iter().position(|&bound| bound > 1000).map(|n| n + 1)
    );
    control::verify_waits(&peer.provider, true);
    let bill = control::Bill {
        tokens: [16, 14, 4],
        charge: 32,
        purchase: if proxied { 4 } else { 22 },
    };
    series.verify(f, source.id, source.item, true, bill).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires disposable PostgreSQL; run alone"]
async fn websocket_routes() {
    for proxied in [false, true] {
        for transport in [Transport::Sse, Transport::Native, Transport::Continue] {
            run(proxied, transport).await;
        }
    }
}

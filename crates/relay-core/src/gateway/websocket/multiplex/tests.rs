use super::*;
use axum::{
    Json, Router,
    http::header::{AUTHORIZATION, CONTENT_TYPE, HOST},
    routing::post,
};
use futures_util::{sink, stream};
use tokio::net::TcpListener;

fn create(lane: &str, input: &str) -> Message {
    Message::Text(
        json!({
            "type": "response.create",
            "model": "relay/upstream-model",
            "stream_id": lane,
            "input": input
        })
        .to_string()
        .into(),
    )
}

#[tokio::test]
async fn idle_physical_socket_observes_retirement_before_or_during_the_wait() {
    for retire_first in [true, false] {
        let runtime = Arc::new(super::super::tests::runtime_with_source(
            "https://example.test/v1",
            Arc::new(|_| panic!("idle connection cannot send")),
        ));
        let key = runtime
            .authenticate(Some(&HeaderValue::from_static("Bearer local-secret")))
            .unwrap();
        if retire_first {
            runtime.retire_for_replacement();
        }
        let mut reader = stream::pending();
        let mut writer = sink::drain();
        let socket = serve_http_io(
            &mut reader,
            &mut writer,
            runtime.clone(),
            key,
            HeaderMap::new(),
        );
        tokio::pin!(socket);
        if !retire_first {
            assert!(futures_util::poll!(&mut socket).is_pending());
            runtime.retire_for_replacement();
        }
        assert_eq!(
            timeout(Duration::from_secs(1), socket).await.unwrap(),
            Exit::Retired
        );
    }
}

#[tokio::test]
async fn stalled_client_write_does_not_block_sibling_admission_or_disconnect() {
    const DEADLINE: Duration = Duration::from_secs(3);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let (requests, mut dispatched) = mpsc::unbounded_channel();
    let app = Router::new().route(
        "/v1/responses",
        post(move |Json(body): Json<Value>| {
            let requests = requests.clone();
            async move {
                let input = body["input"].as_str().unwrap().to_owned();
                requests.send(input.clone()).unwrap();
                let data = format!(
                    "data: {}\n\n",
                    json!({"type":"response.output_text.delta","delta":input})
                );
                let body = stream::iter([Ok::<_, std::io::Error>(data)]).chain(stream::pending());
                Response::builder()
                    .header(CONTENT_TYPE, "text/event-stream")
                    .body(Body::from_stream(body))
                    .unwrap()
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let (events, mut receipts) = mpsc::unbounded_channel();
    let runtime = Arc::new(super::super::tests::runtime_with_source(
        &base_url,
        Arc::new(move |event| {
            events.send(event).unwrap();
        }),
    ));
    let mut headers = HeaderMap::new();
    headers.insert(HOST, HeaderValue::from_static("localhost"));
    headers.insert(
        AUTHORIZATION,
        HeaderValue::from_static("Bearer local-secret"),
    );
    let key = runtime.authenticate(headers.get(AUTHORIZATION)).unwrap();
    let (inbound, mut input) = mpsc::channel(4);
    let (writes, mut writing) = mpsc::unbounded_channel();
    let mut writer = Box::pin(sink::unfold((), move |(), message: Message| {
        let writes = writes.clone();
        async move {
            if let Message::Text(text) = message {
                writes
                    .send(serde_json::from_str::<Value>(&text).unwrap())
                    .unwrap();
                std::future::pending::<()>().await;
            }
            Ok::<_, axum::Error>(())
        }
    }));
    let runtime_for_socket = runtime.clone();
    let socket = tokio::spawn(async move {
        let mut reader = stream::poll_fn(move |cx| input.poll_recv(cx));
        serve_http_io(&mut reader, &mut writer, runtime_for_socket, key, headers).await
    });

    inbound.send(Ok(create("a", "first"))).await.unwrap();
    let frame = timeout(DEADLINE, writing.recv())
        .await
        .expect("first response must reach the writer")
        .unwrap();
    assert_eq!(frame["stream_id"], "a");
    assert_eq!(frame["delta"], "first", "{frame}");
    assert_eq!(dispatched.try_recv().unwrap(), "first");
    inbound.send(Ok(create("a", "queued"))).await.unwrap();
    inbound.send(Ok(create("b", "sibling"))).await.unwrap();
    assert_eq!(
        timeout(DEADLINE, dispatched.recv())
            .await
            .expect("the blocked writer must not stop sibling admission")
            .as_deref(),
        Some("sibling")
    );
    assert_eq!(runtime.candidate_runtime_order()[0].in_flight, 2);

    inbound.send(Ok(Message::Close(None))).await.unwrap();
    timeout(DEADLINE, socket)
        .await
        .expect("Close must cancel active requests without waiting for the write")
        .unwrap();
    assert_eq!(runtime.candidate_runtime_order()[0].in_flight, 0);
    assert!(
        dispatched.try_recv().is_err(),
        "same-lane work must not dispatch"
    );
    assert!(
        writing.try_recv().is_err(),
        "physical writes must stay serial"
    );
    let first = receipts.try_recv().unwrap();
    let second = receipts.try_recv().unwrap();
    assert_ne!(first.request_id, second.request_id);
    for receipt in [first, second] {
        assert!(!receipt.success);
        assert_eq!(receipt.http_status, 499);
        assert_eq!(
            receipt.error_category.as_deref(),
            Some(error_codes::CLIENT_CANCELLED)
        );
        assert_eq!(receipt.attempt, 1);
    }
    assert!(receipts.try_recv().is_err());
    server.abort();
}

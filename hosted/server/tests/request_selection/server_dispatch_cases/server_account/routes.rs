//! Measure the installed serve-text process up to the private account adapter.
//! No proxy belongs between those two peers. A supplier beyond it is not timed.
use super::*;
use crate::statement_metrics::routes as control;
use axum::body::{Body, Bytes};

const BODY_BYTES: usize = 1024 * 1024;
const ENVELOPE_MARGIN: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Profile {
    Short,
    Plain,
    Tools,
}

fn large_body(profile: Profile) -> Value {
    let mut body = json!({"model":OTHER_MODEL,"input":"","max_output_tokens":100});
    let size = BODY_BYTES - ENVELOPE_MARGIN;
    if profile == Profile::Plain {
        let overhead = serde_json::to_vec(&body).unwrap().len();
        body["input"] = "x".repeat(size - overhead).into();
        return body;
    }
    assert_eq!(profile, Profile::Tools);
    let tools = (0..128)
        .map(|n| {
            json!({"type":"function","name":format!("lookup_{n}"),
                "parameters":{"type":"object","properties":{"query":{"type":"string"}}},
                "description":"x".repeat(8000)})
        })
        .collect::<Vec<_>>();
    body["input"] = "x".repeat(control::INPUT).into();
    body["tools"] = tools.into();
    // Leave room for the worker's canonical envelope inside the 1 MiB cap.
    let remaining = size - serde_json::to_vec(&body).unwrap().len();
    body["tools"][0]["description"] = "x".repeat(8000 + remaining).into();
    body
}

fn long_stream() -> Vec<Bytes> {
    use text_stream_fixture::{DELTA, delta, text_response_event, usage};
    let mut frames = vec![text_response_event(
        OTHER_MODEL,
        "in_progress",
        0,
        Value::Null,
        DELTA,
    )];
    frames.extend((1..=64).map(delta));
    frames.push(text_response_event(
        OTHER_MODEL,
        "completed",
        65,
        usage(control::INPUT as i64, 100, 100),
        &DELTA.repeat(64),
    ));
    frames
}

fn paced_reply(frames: Arc<Vec<Bytes>>) -> Response {
    let (tx, rx) = tokio::sync::mpsc::channel(1);
    tokio::spawn(async move {
        for (n, frame) in frames.iter().enumerate() {
            if n > 0 {
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
            if tx.send(Ok::<_, io::Error>(frame.clone())).await.is_err() {
                break;
            }
        }
    });
    Response::builder()
        .header("content-type", "text/event-stream")
        .body(Body::from_stream(
            tokio_stream::wrappers::ReceiverStream::new(rx),
        ))
        .unwrap()
}

#[derive(Clone)]
struct Adapter {
    reader: PgPool,
    source: Uuid,
    endpoint: String,
    provider: Arc<Provider>,
    streaming: bool,
    width: usize,
    input_bytes: usize,
    tools: Option<Arc<Value>>,
    frames: Option<Arc<Vec<Bytes>>>,
}

async fn reply(
    State(peer): State<Adapter>,
    headers: HeaderMap,
    raw: axum::body::Bytes,
) -> Response {
    let n = peer.provider.sends.fetch_add(1, SeqCst);
    let secret = signing_secret(&peer.endpoint, peer.source);
    verify_signed_send(
        &peer.reader,
        SITE,
        &[peer.source],
        &headers,
        &raw,
        secret.as_bytes(),
    )
    .await;
    let body: Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(body["model"], OTHER_MODEL);
    let tag = if peer.width == 1 {
        n
    } else {
        let (_, tag) = body["input"].as_str().unwrap().rsplit_once("op:").unwrap();
        tag.parse().unwrap()
    };
    assert!(body["input"] == control::input(tag, peer.input_bytes));
    if let Some(tools) = &peer.tools {
        assert!(body["tools"] == **tools);
    } else {
        assert!(body.get("tools").is_none());
    }
    assert_eq!(body["stream"] == true, peer.streaming);
    assert!(!headers.contains_key("idempotency-key"));
    assert!(!headers.contains_key("cookie"));
    peer.provider.pause_reply(&body, false).await;
    if let Some(frames) = peer.frames {
        paced_reply(frames)
    } else if peer.streaming {
        control::stream_reply(OTHER_MODEL, control::INPUT)
    } else {
        completed_answer(OTHER_MODEL, control::INPUT as i64).into_response()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires disposable PostgreSQL; run alone"]
async fn signed_routes() {
    run(Profile::Short, 1, 1).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires disposable PostgreSQL; run alone with --nocapture"]
async fn isolated_short_batch() {
    run(Profile::Short, 4, 4).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires disposable PostgreSQL; run alone with --nocapture"]
async fn isolated_plain() {
    run(Profile::Plain, 1, 1).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires disposable PostgreSQL; run alone with --nocapture"]
async fn isolated_large() {
    run(Profile::Tools, 1, 1).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires disposable PostgreSQL; run alone with --nocapture"]
async fn isolated_large_batch() {
    run(Profile::Tools, 4, 4).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires disposable PostgreSQL; run alone with --nocapture"]
async fn isolated_large_queue() {
    run(Profile::Tools, 4, 1).await;
}

async fn run(profile: Profile, width: usize, slots: usize) {
    for streaming in [false, true] {
        println!(
            "signed account streaming={streaming} profile={profile:?} width={width} slots={slots}"
        );
        let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        let endpoint = format!("https://{addr}/v1");
        let config = settings(SITE).replace(
            "[server]",
            &format!("[server]\naccount_supply_port = {}", addr.port()),
        );
        let (f, customer) = install(SITE, config.clone()).await;
        let (source, item, mut roster) =
            route_revisions::publish_ready(&customer.pool, Uuid::new_v4(), &endpoint, 0).await;
        roster[0]["policy"]["slots"] = slots.into();
        let large = profile != Profile::Short;
        let frames = (large && streaming).then(|| Arc::new(long_stream()));
        let mut input_bytes = control::INPUT;
        let mut tools = None;
        let work = if let Some(frames) = &frames {
            control::Workload::long_stream(OTHER_MODEL, frames.concat().into())
        } else if large {
            sqlx::query("SELECT relay_hosted.refresh_local_account_catalog($1,$2)")
                .bind(SITE)
                .bind(json!([{"model":OTHER_MODEL,"publisher":"fixture","http_features":["function_tools"]}]))
                .execute(&customer.pool)
                .await
                .unwrap();
            let mut body = large_body(profile);
            input_bytes = body["input"].as_str().unwrap().len();
            let mut bytes = serde_json::to_vec(&body).unwrap();
            assert_eq!(bytes.len(), BODY_BYTES - ENVELOPE_MARGIN);
            bytes.resize(BODY_BYTES, b' ');
            tools = body.get_mut("tools").map(|v| Arc::new(v.take()));
            control::Workload::large_json(&f, bytes, input_bytes).await
        } else {
            control::Workload::short(OTHER_MODEL, streaming)
        };
        let (link, tls) = tls_pair();
        let listener = Peer::new(socket, tls);
        let accepted = listener.accepted.clone();
        let provider = Arc::new(Provider::default());
        // A 2 ms reply can finish before the next 1 MiB body is admitted.
        // Use the same service time in both batch sizes and the queue control.
        let pause = if width > 1 { 250 } else { control::PAUSE_MS };
        provider.reply_delay_ms.store(pause, SeqCst);
        let peer = listener.serve(
            Router::new()
                .route("/v1/responses", post(reply))
                .with_state(Adapter {
                    reader: customer.pool.clone(),
                    source,
                    endpoint,
                    provider: provider.clone(),
                    streaming,
                    width,
                    input_bytes,
                    tools,
                    frames,
                }),
        );
        let (mut worker, url) =
            workspace_dispatch_cases::start_worker_with_link(&f, &config, Some(link.path())).await;
        // Keep the fixture's normal 15 s readiness lease alive independently
        // of request completions. Drop the renewal loop with the driver.
        route_revisions::refresh(&customer.pool, &roster).await;
        let before = accepted.load(SeqCst);
        let renew = async {
            loop {
                tokio::time::sleep(Duration::from_secs(5)).await;
                route_revisions::refresh(&customer.pool, &roster).await;
            }
        };
        let series = tokio::select! {
            series = work.isolated(&f, &url, worker.0.id(), width) => series,
            () = renew => unreachable!(),
        };
        assert!(worker.0.try_wait().unwrap().is_none());
        peer.abort();
        println!("peer_tls={}", accepted.load(SeqCst) - before);
        assert_eq!(f.sends(), (0, 0));
        assert_eq!(provider.sends.load(SeqCst), control::STARTS);
        control::verify_deliveries(&provider, streaming, width);
        if width > 1 {
            let (pending, running): (i64, i64) = sqlx::query_as(
                "SELECT max(pending),max(running) FROM (
                    SELECT count(*) FILTER (WHERE b.started_at<=a.started_at AND a.started_at<b.closed_at) pending,
                           count(*) FILTER (WHERE b.claimed_at<=a.claimed_at AND a.claimed_at<b.closed_at) running
                    FROM relay_hosted.text_requests a CROSS JOIN relay_hosted.text_requests b
                    WHERE a.workspace_id=$1 AND b.workspace_id=$1 GROUP BY a.id
                ) peaks",
            )
            .bind(f.space)
            .fetch_one(&f.admin)
            .await
            .unwrap();
            println!("peak_open={pending} peak_claimed={running}");
            assert!(pending > 1);
            assert!((1..=slots as i64).contains(&running));
            if slots > 1 {
                assert!(running > 1, "no concurrent execution observed");
            }
        }
        let bill = control::Bill {
            tokens: [control::INPUT as i64, if streaming { 100 } else { 0 }, 100],
            charge: if streaming { 4000 } else { 4300 },
            purchase: 0,
        };
        series.verify(&f, source, item, streaming, bill).await;
    }
}

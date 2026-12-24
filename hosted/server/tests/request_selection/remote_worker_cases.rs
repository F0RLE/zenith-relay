use super::{
    owner_usage_cases::{TAG, owner},
    text_stream_fixture as sse, *,
};
use flate2::{Compression, write::GzEncoder};
use futures_util::{SinkExt, StreamExt};
use std::io::Write;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::{sleep, timeout},
};
use tokio_tungstenite::{connect_async, tungstenite::Message};
use zenith_relay_worker::{Identity, Introduction, LINK, serve, tunnel};

const TOKEN: [u8; 32] = [0x56; 32];

async fn change(reader: &PgPool, id: Uuid, action: &str, revision: i64) -> String {
    let op = Uuid::new_v4();
    let proof = Uuid::new_v4();
    let deadline = sqlx::query_scalar::<_, i64>(
        "SELECT deadline_ms FROM relay_hosted.owner_action_context($1,$2)",
    )
    .bind(ORIGIN)
    .bind(TAG)
    .fetch_one(reader)
    .await
    .unwrap();
    let approved = sqlx::query_scalar::<_, String>(
        "SELECT relay_hosted.issue_owner_action($1,$2,owner_id,$3,$4,NULL,NULL,$5,$6)
         FROM relay_hosted.owner_action_context($1,$2)",
    )
    .bind(ORIGIN)
    .bind(TAG)
    .bind(proof)
    .bind(deadline)
    .bind(format!("worker_{action}"))
    .bind(op)
    .fetch_one(reader)
    .await
    .unwrap();
    assert_eq!(approved, "issued");
    sqlx::query_scalar(
        "SELECT relay_hosted.change_worker($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,NULL,NULL,NULL,NULL,$11)",
    )
    .bind(ORIGIN)
    .bind(TAG)
    .bind(op)
    .bind(id)
    .bind(revision)
    .bind(action)
    .bind((action == "add").then_some("Fixture node"))
    .bind((action == "add").then_some(4i32))
    .bind(match action {
        "add" => Some(digest(&SHA256, &TOKEN).as_ref().to_vec()),
        "update" => Some(vec![22_u8; 32]),
        _ => None,
    })
    .bind(proof.as_bytes().as_slice())
    .bind(deadline)
    .fetch_one(reader)
    .await
    .unwrap()
}

async fn join(
    f: &Fixture,
    id: Uuid,
    identity: &Identity,
    token: [u8; 32],
) -> Option<tokio::task::JoinHandle<()>> {
    let (ws, _) = connect_async(format!("{}{LINK}", f.server.url.replace("http:", "ws:")))
        .await
        .unwrap();
    handshake(ws, id, identity, token).await
}

async fn handshake<T>(
    mut ws: tokio_tungstenite::WebSocketStream<T>,
    id: Uuid,
    identity: &Identity,
    token: [u8; 32],
) -> Option<tokio::task::JoinHandle<()>>
where
    T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    ws.send(Message::Binary(
        serde_json::to_vec(&Introduction {
            node: id,
            certificate: identity.certificate.clone(),
            version: 1,
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
    let Message::Binary(cert) = ws.next().await.unwrap().unwrap() else {
        panic!()
    };
    let pipe = tunnel(ws, Message::Binary, |msg| {
        if let Message::Binary(data) = msg {
            Some(data)
        } else {
            None
        }
    });
    let mut tls = identity.connect(pipe, &cert).await.unwrap();
    tls.write_all(&token).await.unwrap();
    tls.write_all(&[11; 32]).await.unwrap();
    tls.flush().await.unwrap();
    if tls.read_u8().await.ok() != Some(1) {
        return None;
    }
    Some(tokio::spawn(async move {
        let _ = serve(tls, 4).await;
    }))
}

#[cfg(feature = "caddy-tests")]
#[tokio::test]
#[ignore = "requires RELAY_TEST_CADDY and disposable PostgreSQL via RELAY_TEST_PG_BIN"]
async fn edge_only_passes_a_clean_native_worker_upgrade_to_text() {
    use tokio_tungstenite::{WebSocketStream, tungstenite::protocol::Role};
    let f = Fixture::new().await;
    let reader = owner(&f).await;
    let id = Uuid::new_v4();
    assert_eq!(change(&reader, id, "add", 0).await, "applied");
    let control = Listener::start(Router::new()).await;
    let port = |l: &Listener| reqwest::Url::parse(&l.url).unwrap().port().unwrap();
    let edge = caddy::Edge::start(
        caddy::reserve(),
        port(&control),
        Some(port(&f.server)),
        None,
    )
    .await;
    let upgrade = |path| {
        edge.get(path)
            .header("connection", "Upgrade")
            .header("upgrade", "websocket")
            .header("sec-websocket-version", "13")
            .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
    };
    for name in [
        "authorization",
        "cookie",
        "origin",
        "sec-websocket-protocol",
    ] {
        assert_eq!(
            upgrade(LINK)
                .header(name, "fixture")
                .send()
                .await
                .unwrap()
                .status(),
            405
        );
    }
    assert_eq!(upgrade("/v1/responses").send().await.unwrap().status(), 405);
    let r = upgrade(LINK).send().await.unwrap();
    assert_eq!(r.status(), 101);
    let socket =
        WebSocketStream::from_raw_socket(r.upgrade().await.unwrap(), Role::Client, None).await;
    let task = handshake(socket, id, &Identity::new().unwrap(), TOKEN)
        .await
        .unwrap();
    wait_for(&reader, |rows| rows[0]["stats"]["capacity"] == 2).await;
    task.abort();
    assert_eq!(f.sends(), (0, 0));
}

async fn wait_for(reader: &PgPool, predicate: impl Fn(&Value) -> bool) {
    timeout(Duration::from_secs(8), async {
        loop {
            let nodes = sqlx::query_scalar::<_, Value>("SELECT relay_hosted.owner_workers($1,$2)")
                .bind(ORIGIN)
                .bind(TAG)
                .fetch_one(reader)
                .await
                .unwrap();
            if predicate(&nodes) {
                return;
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("worker state did not converge");
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn enrollment_is_single_use_reconnect_requires_the_original_key_and_owner_can_revoke() {
    let f = Fixture::new().await;
    let reader = owner(&f).await;
    db::check_runtime(&reader, ORIGIN).await.unwrap();
    let id = Uuid::new_v4();
    let key = Identity::new().unwrap();
    assert_eq!(change(&reader, id, "add", 0).await, "applied");
    assert!(
        sqlx::query_scalar::<_, Option<Value>>("SELECT relay_hosted.owner_workers($1,$2)")
            .bind(ORIGIN)
            .bind([0_u8; 32].as_slice())
            .fetch_one(&reader)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT has_table_privilege(current_user,'relay_hosted.worker_links','select')"
        )
        .fetch_one(&reader)
        .await
        .unwrap()
    );
    wait_for(&reader, |rows| rows[0]["pending"] == true).await;
    assert!(join(&f, id, &key, [1; 32]).await.is_none());
    let task = join(&f, id, &key, TOKEN).await.unwrap();
    wait_for(&reader, |rows| {
        rows[0]["stats"]["capacity"] == 2
            && rows[0]["stats"]["max_slots"] == 4
            && rows[0]["stats"]["version"].is_string()
            && rows[0]["automatic"] == false
    })
    .await;
    assert!(join(&f, id, &key, TOKEN).await.is_none());
    task.abort();
    let _ = task.await;
    sqlx::query("UPDATE relay_hosted.worker_links SET last_seen=now()-interval '15 seconds'")
        .execute(&f.admin)
        .await
        .unwrap();
    assert!(
        join(&f, id, &Identity::new().unwrap(), TOKEN)
            .await
            .is_none()
    );
    let task = join(&f, id, &key, [0; 32]).await.unwrap();
    assert_eq!(change(&reader, id, "pause", 1).await, "applied");
    wait_for(&reader, |rows| {
        rows[0]["enabled"] == false && rows[0]["stats"]["capacity"] == 0
    })
    .await;
    assert_eq!(change(&reader, id, "resume", 1).await, "conflict");
    assert_eq!(change(&reader, id, "resume", 2).await, "applied");
    wait_for(&reader, |rows| rows[0]["stats"]["capacity"] == 2).await;
    assert_eq!(change(&reader, id, "remove", 3).await, "applied");
    timeout(Duration::from_secs(6), task)
        .await
        .unwrap()
        .unwrap();
    assert!(join(&f, id, &key, TOKEN).await.is_none());
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn remote_compression_streams_before_terminal_and_settles_exactly_once() {
    let f = Fixture::new().await;
    sse::qualify(&f, &sse::qualifier(&f).await, &f.a).await;
    let reader = owner(&f).await;
    let id = Uuid::new_v4();
    assert_eq!(change(&reader, id, "add", 0).await, "applied");
    let task = join(&f, id, &Identity::new().unwrap(), TOKEN)
        .await
        .unwrap();
    wait_for(&reader, |rows| rows[0]["stats"]["capacity"] == 2).await;
    let writer = sse::StreamWriter::arm(&f.a, "text/event-stream");
    let begin = sse::response_event("in_progress", 0, Value::Null);
    let end = sse::response_event("completed", 1, sse::usage(6, 0, 2));
    writer.write(begin.clone());
    let raw = serde_json::to_vec(
        &json!({"model":MODEL,"input":"x".repeat(1000),"max_output_tokens":100,"stream":true}),
    )
    .unwrap();
    let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
    gz.write_all(&raw).unwrap();
    let data = gz.finish().unwrap();
    let send = |checksum: String| {
        f.http
            .post(format!("{}/v1/responses", f.server.url))
            .bearer_auth(&f.bearer)
            .header("content-type", "application/json")
            .header("accept-encoding", "gzip")
            .header("content-encoding", "gzip")
            .header("x-relay-decoded-sha256", checksum)
            .header("idempotency-key", "worker-gzip")
            .body(data.clone())
            .send()
    };
    let mut response = send(hex::encode(digest(&SHA256, &raw))).await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers().get("content-encoding").unwrap(), "gzip");
    let rid = request_id(&response);
    let mut chunks = timeout(Duration::from_secs(3), response.chunk())
        .await
        .unwrap()
        .unwrap()
        .unwrap()
        .to_vec();
    writer.write(end.clone());
    chunks.extend_from_slice(&response.bytes().await.unwrap());
    assert_eq!(
        zenith_relay_worker::decode(&chunks).unwrap(),
        [begin, end].concat()
    );
    sse::duplicate(&f, "worker-gzip", rid, "relay_request_result_unavailable").await;
    wait_for(&reader, |rows| rows[0]["stats"]["completed"] == 2).await;
    task.abort();
    assert_eq!(send("01".repeat(32)).await.unwrap().status(), 400);
    let counts = sqlx::query_as::<_, (i64, i64)>(
        "SELECT count(*), count(*) FILTER (WHERE accounting='settled')
         FROM relay_hosted.text_requests",
    )
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(counts, (1, 1));
    assert_eq!(f.sends(), (2, 0));
}

fn large_delta(sequence: u64) -> axum::body::Bytes {
    sse::event(
        "response.output_text.delta",
        sequence,
        json!({
            "item_id":"msg_fixture","output_index":0,"content_index":0,"delta":"x".repeat(4096),"logprobs":[]
        }),
    )
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn losing_a_paused_worker_mid_stream_preserves_bytes_and_does_not_replay() {
    let f = Fixture::new().await;
    sse::qualify(&f, &sse::qualifier(&f).await, &f.a).await;
    let reader = owner(&f).await;
    let id = Uuid::new_v4();
    assert_eq!(change(&reader, id, "add", 0).await, "applied");
    let task = join(&f, id, &Identity::new().unwrap(), TOKEN)
        .await
        .unwrap();
    wait_for(&reader, |rows| rows[0]["stats"]["capacity"] == 2).await;
    let writer = sse::StreamWriter::arm(&f.a, "text/event-stream");
    let start = sse::response_event("in_progress", 0, Value::Null);
    let before = large_delta(1);
    let after = large_delta(2);
    let terminal = sse::response_event("completed", 3, sse::usage(6, 0, 2));
    writer.write(start.clone());
    let mut response = sse::submit(&f, "worker-cut")
        .header("accept-encoding", "gzip")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let rid = request_id(&response);
    let mut output = response.chunk().await.unwrap().unwrap().to_vec();
    writer.write(before.clone());
    let part = timeout(Duration::from_secs(3), response.chunk())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(
        part.len() < before.len() / 2,
        "first large frame should be compressed remotely"
    );
    output.extend_from_slice(&part);
    assert_eq!(change(&reader, id, "pause", 1).await, "applied");
    wait_for(&reader, |rows| {
        rows[0]["stats"]["streams"] == 1 && rows[0]["stats"]["capacity"] == 0
    })
    .await;
    task.abort();
    let _ = task.await;
    writer.write(after.clone());
    writer.write(terminal.clone());
    output.extend_from_slice(&response.bytes().await.unwrap());
    assert_eq!(
        zenith_relay_worker::decode(&output).unwrap(),
        [start, before, after, terminal].concat()
    );
    sse::duplicate(&f, "worker-cut", rid, "relay_request_result_unavailable").await;
    assert_eq!(f.sends(), (2, 0));
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM relay_hosted.text_requests WHERE accounting='settled'"
        )
        .fetch_one(&f.admin)
        .await
        .unwrap(),
        1
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn two_servers_split_slow_uploads_without_granting_or_duplicating_dispatch() {
    let f = Fixture::new().await;
    let reader = owner(&f).await;
    let mut tasks = Vec::new();
    for _ in 0..2 {
        let id = Uuid::new_v4();
        assert_eq!(change(&reader, id, "add", 0).await, "applied");
        tasks.push(
            join(&f, id, &Identity::new().unwrap(), TOKEN)
                .await
                .unwrap(),
        );
    }
    wait_for(&reader, |rows| {
        rows.as_array()
            .unwrap()
            .iter()
            .all(|row| row["stats"]["capacity"].as_u64().unwrap_or_default() > 0)
    })
    .await;
    let send = || async {
        let mut stream =
            tokio::net::TcpStream::connect(f.server.url.strip_prefix("http://").unwrap())
                .await
                .unwrap();
        let head = format!(
            "POST /v1/responses HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: 524288\r\n\r\n",
            f.bearer
        );
        stream.write_all(head.as_bytes()).await.unwrap();
        stream.write_all(&vec![b' '; 16 * 1024]).await.unwrap();
        sleep(Duration::from_millis(300)).await;
        // Malformed body: it must take the usual validation path on the primary.
        stream.write_all(&vec![b' '; 496 * 1024]).await.unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        assert!(response.starts_with(b"HTTP/1.1 400 "));
    };
    timeout(Duration::from_secs(8), async {
        tokio::join!(send(), send())
    })
    .await
    .unwrap();
    wait_for(&reader, |rows| {
        rows.as_array()
            .unwrap()
            .iter()
            .all(|row| row["stats"]["completed"] == 1 && row["stats"]["active"] == 0)
    })
    .await;
    for task in tasks {
        task.abort();
    }
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn old_build_reconnecting_after_an_update_is_not_restarted_again() {
    let f = Fixture::new().await;
    let reader = owner(&f).await;
    let id = Uuid::new_v4();
    let key = Identity::new().unwrap();
    assert_eq!(change(&reader, id, "add", 0).await, "applied");
    let task = join(&f, id, &key, TOKEN).await.unwrap();
    wait_for(&reader, |rows| rows[0]["stats"]["capacity"] == 2).await;
    assert_eq!(change(&reader, id, "update", 1).await, "applied");
    timeout(Duration::from_secs(8), task)
        .await
        .unwrap()
        .unwrap();
    sqlx::query("UPDATE relay_hosted.worker_links SET last_seen=now()-interval '15 seconds'")
        .execute(&f.admin)
        .await
        .unwrap();
    let old = join(&f, id, &key, [0; 32]).await.unwrap();
    wait_for(&reader, |rows| {
        rows[0]["updating"] == false && rows[0]["stats"]["capacity"] == 2
    })
    .await;
    old.abort();
    assert_eq!(f.sends(), (0, 0));
}

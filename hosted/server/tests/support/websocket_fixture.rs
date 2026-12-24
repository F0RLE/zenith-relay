use super::request_fixture::{Fixture, Listener, MODEL, Provider};
use axum::{
    extract::{Request as AxumRequest, State},
    response::{IntoResponse, Response},
};
use futures_util::SinkExt;
use serde_json::{Value, json};
use std::sync::{
    Arc, LazyLock, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
};
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, handshake::client::Request};
use uuid::Uuid;
use yawc::{
    DeflatePool, HttpStream, Options, WebSocket,
    frame::{Frame, OpCode},
};
use zenith_relay_core::gateway::hosted::HOSTED_TEXT_BODY_BYTES;

static COMPRESSION: LazyLock<DeflatePool> = LazyLock::new(|| DeflatePool::new(8));

pub(super) fn handshake(server: &Listener, bearer: Option<&str>) -> Request {
    let mut request = format!(
        "ws://{}/v1/responses",
        server.url.strip_prefix("http://").unwrap()
    )
    .into_client_request()
    .unwrap();
    if let Some(bearer) = bearer {
        request
            .headers_mut()
            .insert("authorization", format!("Bearer {bearer}").parse().unwrap());
    }
    request
}

#[derive(Default)]
pub(super) struct NativeScript {
    pub(super) upgraded: AtomicUsize,
    pub(super) live: AtomicUsize,
    pub(super) idle_pings: AtomicUsize,
    pub(super) writes: Mutex<Vec<(usize, Value)>>,
    pub(super) compression: AtomicBool,
    pub(super) pong: tokio::sync::Notify,
    pub(super) ping: tokio::sync::Notify,
}

pub(super) async fn native_upstream(
    State(state): State<Arc<Provider>>,
    mut req: AxumRequest,
) -> Response {
    let headers = req.headers();
    assert_eq!(headers["authorization"], "Bearer fixture-supplier");
    for header in ["x-relay-responses-transport", "x-relay-responses-history"] {
        assert!(!headers.contains_key(header));
    }
    let compress = state.websocket.compression.load(SeqCst);
    let mut options = Options::default()
        .with_limits(HOSTED_TEXT_BODY_BYTES + 1, HOSTED_TEXT_BODY_BYTES + 1)
        .with_utf8();
    if compress {
        assert_eq!(
            headers["sec-websocket-extensions"],
            "permessage-deflate; client_no_context_takeover; server_no_context_takeover"
        );
        options = options
            .with_low_latency_compression()
            .with_deflate_pool(COMPRESSION.clone())
            .with_compression_threshold(4096);
    }
    let (reply, upgrade) = WebSocket::upgrade_with_options(&mut req, options).unwrap();
    tokio::spawn(async move { serve_fixture(upgrade.await.unwrap(), state, compress).await });
    reply.into_response()
}

struct Live<'a>(&'a AtomicUsize);

impl Drop for Live<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, SeqCst);
    }
}

async fn serve_fixture(mut socket: WebSocket<HttpStream>, state: Arc<Provider>, compress: bool) {
    let connection = state.websocket.upgraded.fetch_add(1, SeqCst);
    state.websocket.live.fetch_add(1, SeqCst);
    let _live = Live(&state.websocket.live);
    let mut previous = None;
    let mut seq = 0;
    loop {
        let Ok(body) = socket.next_frame().await else {
            break;
        };
        match body.opcode() {
            OpCode::Ping => {
                assert!(socket.flush().await.is_ok());
                state.websocket.idle_pings.fetch_add(1, SeqCst);
                state.websocket.ping.notify_one();
                continue;
            }
            OpCode::Pong => continue,
            OpCode::Text => (),
            _ => break,
        }
        let body: Value = serde_json::from_slice(body.payload()).unwrap();
        state
            .websocket
            .writes
            .lock()
            .unwrap()
            .push((connection, body.clone()));
        assert_eq!(body["type"], "response.create");
        assert_eq!(body["store"], false);
        for field in ["stream_id", "stream", "relay_idempotency_key"] {
            assert!(body.get(field).is_none(), "leaked {field}");
        }
        assert_eq!(body["previous_response_id"].as_str(), previous.as_deref());
        if body["input"] == "Disconnect fixture." {
            break;
        }
        let rejection = match body["input"].as_str() {
            Some("Expire parent upstream." | "Expire parent with a flat error.") => {
                assert!(previous.is_some());
                let code = "previous_response_not_found";
                let message = "Private supplier details";
                Some(if body["input"] == "Expire parent upstream." {
                    json!({"status":400,"error":{"type":"invalid_request_error",
                        "code":code,"param":"previous_response_id","message":message}})
                } else {
                    json!({"status":400,"code":code,"param":"previous_response_id","message":message})
                })
            }
            Some("Expire upstream connection.") => Some(json!({"status":400,"error":{
                "type":"invalid_request_error","code":"websocket_connection_limit_reached",
                "message":"Private supplier details"}})),
            _ => None,
        };
        if let Some(rejection) = rejection {
            assert!(frame(&mut socket, "error", rejection).await);
            break;
        }
        let id = format!("resp_native_{connection}_{seq}");
        let mut response = json!({"id":id,"model":MODEL,"status":"in_progress","output":[]});
        assert!(
            frame(
                &mut socket,
                "response.created",
                json!({"response":response})
            )
            .await
        );
        let gate = state.reply_gate.lock().unwrap().take();
        if let Some(gate) = gate {
            gate.entered.notify_one();
            gate.release.notified().await;
        }
        #[cfg(feature = "statement-metrics-tests")]
        state.pause_reply(&body, true).await;
        let first = body["generate"] == false;
        let has_result = body["input"].as_array().is_some_and(|items| {
            items
                .iter()
                .any(|item| item["type"] == "function_call_output")
        });
        let calls_tool = !first && !has_result && body["tools"].is_array();
        if calls_tool {
            let delta = json!({"item_id":"fc_fixture","output_index":0,"delta":"{}"});
            assert!(frame(&mut socket, "response.function_call_arguments.delta", delta).await);
        }
        response["status"] = json!("completed");
        response["usage"] = if first {
            let long = body["prompt_cache_options"]["ttl"] == "12h";
            json!({"input_tokens":16,"output_tokens":0,"input_tokens_details":{
                "cached_tokens":4,"cache_write_tokens":10,
                "cache_write_tokens_details":{"ttl_30m_tokens":if long { 0 } else { 10 },"ttl_12h_tokens":if long { 10 } else { 0 }}
            }})
        } else {
            json!({"input_tokens":16,"output_tokens":4,"output_tokens_details":{"reasoning_tokens":2},
                "input_tokens_details":{"cached_tokens":14,"cache_write_tokens":0}})
        };
        if calls_tool {
            response["output"] = json!([
                {"type":"reasoning","id":"rs_fixture","encrypted_content":"OPAQUE-fixture-blob","summary":[]},
                {"type":"function_call","id":"fc_fixture","call_id":"call_fixture","name":"lookup",
                    "arguments":"{}","status":"completed","caller":{"type":"direct"}}
            ]);
        } else if !first {
            let text = if compress {
                "Synthetic reply. ".repeat(600)
            } else {
                "Ready.".into()
            };
            response["output"] = json!([
                {"type":"message","id":"msg_fixture","role":"assistant","status":"completed",
                    "content":[{"type":"output_text","text":text,"annotations":[]}]}
            ]);
        }
        assert!(
            frame(
                &mut socket,
                "response.completed",
                json!({"response":response})
            )
            .await
        );
        previous = Some(id);
        seq += 1;
        if body["input"] == "Ping while idle." {
            let ping = b"fixture".as_slice();
            assert!(socket.send(Frame::ping(ping)).await.is_ok());
            let Ok(pong) = socket.next_frame().await else {
                break;
            };
            assert_eq!(pong.opcode(), OpCode::Pong);
            assert_eq!(pong.payload().as_ref(), ping);
            state.websocket.pong.notify_one();
        }
    }
}

async fn frame(socket: &mut WebSocket<HttpStream>, kind: &str, mut fields: Value) -> bool {
    fields["type"] = json!(kind);
    socket.send(Frame::text(fields.to_string())).await.is_ok()
}

pub(super) async fn qualify(f: &Fixture, item: Uuid, features: i16, checked: &str, expires: &str) {
    qualify_workspace(f, item, f.space, features, checked, expires).await;
}

pub(super) async fn qualify_workspace(
    f: &Fixture,
    item: Uuid,
    workspace: Uuid,
    features: i16,
    checked: &str,
    expires: &str,
) {
    sqlx::query(
        "INSERT INTO relay_hosted.text_websocket_checks(item,revision,workspace_id,checked_at,valid_until,features,lifetimes)
         VALUES($1,1,$2,clock_timestamp()+$4::text::interval,clock_timestamp()+$5::text::interval,$3,2)",
    )
    .bind(item).bind(workspace).bind(features).bind(checked).bind(expires)
    .execute(&f.admin).await.unwrap();
}

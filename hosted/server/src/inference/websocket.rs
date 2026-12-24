//! Opt-in Responses ingress for the loopback worker.
mod upstream;

use super::{
    Continuation, HostedTextRequest, Ingress, Key, PREVIOUS_RESPONSE_NOT_FOUND, ReadError,
    Transport,
    admission::{HistoryPermit, SocketBudget},
    bearer, err, protocol_http, repeated_turn,
    stream::{Reply, SocketEvent},
    submit,
};
use crate::auth::browser;
use axum::{
    body::to_bytes,
    extract::{Request, State},
    http::{Uri, header},
    response::{IntoResponse, Response},
};
use futures_util::SinkExt;
use ring::hmac;
use serde_json::{Value, json};
use std::{
    collections::{HashSet, VecDeque},
    future::Future,
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::watch,
    time::{Instant, MissedTickBehavior, interval_at, sleep_until, timeout},
};
use upstream::{NativeHistory, NativeTurn, ReplayMode};
use uuid::Uuid;
use yawc::{
    HttpStream, WebSocket,
    close::CloseCode,
    frame::{Frame, OpCode},
};
use zenith_relay_core::{
    WireApi,
    gateway::hosted::{
        HOSTED_TEXT_BODY_BYTES, HostedRequestError, HostedResponsesHistory, HostedServiceIssue,
        HostedSocketTurn, HostedTerminalKind,
    },
    is_ascii_token,
    protocol::{RESPONSES_WEBSOCKET_LIFETIME, responses_websocket_limit_event},
};

mod transport;

type ClientSocket = WebSocket<HttpStream>;

const IDLE: Duration = Duration::from_secs(30);
const NATIVE_PARENT_IDLE: Duration = Duration::from_secs(30 * 60);
const IDLE_PING: Duration = Duration::from_secs(20);
const CONNECTION_LIMIT: &str = zenith_relay_core::error_codes::WEBSOCKET_CONNECTION_LIMIT;
const WRITE_BUDGET: Duration = Duration::from_secs(5);
const MAX_CHECKPOINTS: usize = 8;
const MAX_CHECKPOINT_IDS: usize = 256;
const TRANSPORT: &str = "x-relay-responses-transport";
const HISTORY: &str = "x-relay-responses-history";

#[derive(Clone, Copy)]
enum Mode {
    Bridge,
    Native,
    AppendOnly,
}

impl Mode {
    fn native(self) -> bool {
        !matches!(self, Self::Bridge)
    }

    fn replay(self, omitted_parent: bool) -> ReplayMode {
        match self {
            Self::AppendOnly if omitted_parent => ReplayMode::Infer,
            Self::AppendOnly => ReplayMode::Seed,
            _ => ReplayMode::Off,
        }
    }
}

pub(super) async fn upgrade(State(ingress): State<Arc<Ingress>>, req: Request) -> Response {
    let Some((parts, ws, options)) = transport::upgrade(req).await else {
        return err(405, "relay_websocket_upgrade_required", None);
    };
    let headers = &parts.headers;
    // Native API clients only. Never accept credentials in cookies, query
    // strings, or WebSocket subprotocols.
    if parts.uri.query().is_some()
        || [
            header::ORIGIN,
            header::COOKIE,
            header::SEC_WEBSOCKET_PROTOCOL,
        ]
        .iter()
        .any(|name| headers.contains_key(name))
        || headers.contains_key("idempotency-key")
    {
        return err(400, "relay_invalid_request", None);
    }
    let native = match browser::one(headers, TRANSPORT) {
        Some("upstream") => true,
        None if !headers.contains_key(TRANSPORT) => false,
        _ => return err(400, "relay_invalid_request", None),
    };
    let mode = match browser::one(headers, HISTORY) {
        Some("append-only") if native => Mode::AppendOnly,
        None if !headers.contains_key(HISTORY) && native => Mode::Native,
        None if !headers.contains_key(HISTORY) => Mode::Bridge,
        _ => return err(400, "relay_invalid_request", None),
    };
    let Some(mut key) = bearer(headers).and_then(Key::parse) else {
        return err(401, "relay_invalid_key", None);
    };
    let Some(sockets) = &ingress.sockets else {
        return err(405, "relay_websocket_upgrade_required", None);
    };
    let busy = || {
        sockets.record_busy();
        protocol_http::read_busy(WireApi::Responses)
    };
    let Some(checking) = sockets.begin_upgrade() else {
        return busy();
    };
    let workspace = match sockets.auth.run(ingress.lookup_workspace(&key)).await {
        Ok(Ok(workspace)) => workspace,
        Ok(Err((status, code))) => return err(status, code, None),
        Err(ReadError::Busy) => return busy(),
        Err(ReadError::TimedOut) => return err(503, "relay_unavailable", None),
    };
    let Some(permit) = sockets.admit(checking, workspace) else {
        return busy();
    };
    let Some(mut draining) = ingress.drain.upgrade() else {
        return protocol_http::read_unavailable(WireApi::Responses);
    };
    let Ok((response, upgraded)) = ws.upgrade(options) else {
        return err(503, "relay_unavailable", None);
    };
    key.observe_dialog(headers);
    let bridge = sockets.clone();
    tokio::spawn(async move {
        let _permit = permit;
        let expires_at = Instant::now() + RESPONSES_WEBSOCKET_LIFETIME;
        let Ok(mut socket) = (tokio::select! {
            biased;
            () = sleep_until(expires_at) => return,
            () = wait_for_drain(&mut draining) => return,
            result = upgraded => result,
        }) else {
            return;
        };
        tokio::select! {
            biased;
            () = sleep_until(expires_at) => close_at_connection_limit(&mut socket, None).await,
            () = run(
                &ingress,
                &key,
                workspace,
                &mut socket,
                mode,
                bridge,
                &mut draining,
            ) => {}
        }
    });
    response.into_response()
}

async fn receive(
    socket: &mut ClientSocket,
    key: &Key,
    mode: Mode,
    idle: Duration,
) -> Option<HostedSocketTurn> {
    let next = async {
        let mut heartbeat = interval_at(Instant::now() + IDLE_PING, IDLE_PING);
        heartbeat.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            let frame = tokio::select! {
                biased;
                frame = socket.next_frame() => frame.ok()?,
                _ = heartbeat.tick(), if idle == NATIVE_PARENT_IDLE => {
                    timeout(WRITE_BUDGET, socket.send(Frame::ping(&[][..])))
                        .await.ok()?.ok()?;
                    continue;
                }
            };
            match frame.opcode() {
                OpCode::Text => return Some(frame),
                OpCode::Ping | OpCode::Pong => (),
                _ => return None,
            }
        }
    };
    let raw = timeout(idle, next).await.ok()??;
    let turn = if mode.native() {
        HostedSocketTurn::parse_native(raw.payload(), &key.mac)
    } else {
        HostedSocketTurn::parse(raw.payload(), &key.mac)
    };
    match turn {
        Ok(turn) => Some(turn),
        Err(rejection) => {
            let tag = EventTag::new(rejection.stream_id.as_deref());
            // A rejected turn has no reservation. The client can send a
            // corrected event on a fresh connection.
            let _ = send(
                socket,
                tag.error(rejection.status, rejection.code, rejection.param),
            )
            .await;
            None
        }
    }
}

async fn wait_for_drain(draining: &mut watch::Receiver<bool>) {
    let _ = draining.wait_for(|value| *value).await;
}

async fn run(
    ingress: &Ingress,
    key: &Key,
    workspace: Uuid,
    socket: &mut ClientSocket,
    mode: Mode,
    bridge: Arc<SocketBudget>,
    draining: &mut watch::Receiver<bool>,
) {
    let mut history = SocketHistory::new(bridge);
    loop {
        let retained = history.native.has_parent();
        let idle = if retained { NATIVE_PARENT_IDLE } else { IDLE };
        let next = tokio::select! {
            biased;
            () = wait_for_drain(draining) => {
                let close = Frame::close(CloseCode::Restart, "Worker restarting");
                let _ = timeout(WRITE_BUDGET, socket.send(close)).await;
                return;
            }
            () = history.native.wait_for_end(), if retained => {
                history.native = NativeHistory::default();
                continue;
            }
            next = receive(socket, key, mode, idle) => next,
        };
        let Some(turn) = next else {
            return;
        };
        let HostedSocketTurn {
            mut text,
            stream_id,
            operation,
            previous_response_id,
            previous_response_id_omitted,
        } = turn;
        let tag = EventTag::new(stream_id.as_deref());
        let op = operation.as_deref().map(|value| key.operation(value));
        let request = async {
            let permit = match ingress
                .admit_request(key, super::TurnKind::WebSocket(workspace))
                .await
            {
                Ok(permit) => permit,
                Err((status, code)) => return Err(err(status, code, None)),
            };
            let uri = Uri::from_static("/v1/responses");
            if mode.native() {
                let turn = history.native.prepare(
                    key,
                    tag.lane,
                    &mut text,
                    previous_response_id.as_deref(),
                    mode.replay(previous_response_id_omitted),
                );
                let turn = match turn {
                    Ok(turn) => turn,
                    Err(stable) => {
                        return Err(missing_parent(ingress, key, op, stable).await);
                    }
                };
                let reply = submit(ingress, key, permit, op, &text, uri, turn.transport()).await;
                return Ok((reply, text, Some(turn)));
            }
            let (text, continuation) = match previous_response_id {
                Some(id) => {
                    let stable = continuation_tag(key, &id, &text);
                    let Some(checkpoint) = history.find(&id, tag.lane) else {
                        return Err(missing_parent(ingress, key, op, stable).await);
                    };
                    let parent = checkpoint.request_id;
                    let text = match checkpoint.history.append(text) {
                        Ok(text) => text,
                        Err(HostedRequestError::TooLarge) => {
                            let (status, code) = HostedRequestError::TooLarge.wire_failure();
                            return Err(err(status, code, None));
                        }
                        Err(HostedRequestError::Invalid) => {
                            return Err(missing_parent(ingress, key, op, stable).await);
                        }
                    };
                    (text, Some(Continuation { parent, stable }))
                }
                None => (text, None),
            };
            let reply = submit(
                ingress,
                key,
                permit,
                op,
                &text,
                uri,
                Transport::Bridge(continuation),
            )
            .await;
            Ok((reply, text, None))
        };
        let Some(result) = while_open(socket, request).await else {
            return;
        };
        let (reply, text, turn) = match result {
            Ok((reply, text, turn)) => (reply, Some(text), turn),
            Err(response) => (response.into(), None, None),
        };
        if !deliver(socket, key, tag, reply, text.as_ref(), turn, &mut history).await {
            return;
        }
    }
}

fn continuation_tag(key: &Key, parent: &str, text: &HostedTextRequest) -> hmac::Tag {
    let mut mac = hmac::Context::with_key(&key.mac);
    mac.update(b"responses-continuation-v1\0");
    mac.update(parent.as_bytes());
    mac.update(b"\0");
    mac.update(text.body());
    mac.sign()
}

async fn missing_parent(
    ingress: &Ingress,
    key: &Key,
    op: Option<hmac::Tag>,
    stable: hmac::Tag,
) -> Response {
    repeated_turn(ingress, key, op, stable, true)
        .await
        .map(|refusal| refusal.response(WireApi::Responses))
        .unwrap_or_else(|| err(400, PREVIOUS_RESPONSE_NOT_FOUND, None))
}

struct SocketHistory {
    bridge: Arc<SocketBudget>,
    checkpoints: VecDeque<Checkpoint>,
    seen: HashSet<String>,
    native: NativeHistory,
}

struct Checkpoint {
    id: String,
    lane: Option<String>,
    request_id: Uuid,
    history: HostedResponsesHistory,
    _bytes: HistoryPermit,
}

impl SocketHistory {
    fn new(bridge: Arc<SocketBudget>) -> Self {
        Self {
            bridge,
            checkpoints: Default::default(),
            seen: Default::default(),
            native: Default::default(),
        }
    }

    fn find(&self, id: &str, lane: Option<&str>) -> Option<&Checkpoint> {
        if let Some(saved) = self.checkpoints.iter().find(|p| p.lane.as_deref() == lane) {
            return (saved.id == id).then_some(saved);
        }
        // A new lane can fork from a retained parent without consuming it.
        self.checkpoints.iter().find(|p| p.id == id)
    }

    fn forget(&mut self, lane: Option<&str>) {
        self.checkpoints.retain(|p| p.lane.as_deref() != lane);
        self.native = NativeHistory::default();
    }

    fn terminal(&mut self, tag: &EventTag<'_>, request: &HostedTextRequest, response: &Value) {
        let Some((id, request_id)) = response["id"]
            .as_str()
            .filter(|id| is_ascii_token(id, 256))
            .zip(tag.request)
        else {
            return;
        };
        if self.seen.contains(id) {
            // A reused upstream ID is ambiguous, even if the earlier lane
            // could otherwise still be continued.
            self.checkpoints.retain(|p| p.id != id);
            return;
        }
        if self.seen.len() >= MAX_CHECKPOINT_IDS {
            return;
        }
        self.seen.insert(id.to_owned());
        let Some(history) = HostedResponsesHistory::checkpoint(request, response) else {
            return;
        };
        let mut retained: usize = self.checkpoints.iter().map(|p| p.history.input_len()).sum();
        while self.checkpoints.len() == MAX_CHECKPOINTS
            || retained + history.input_len() > HOSTED_TEXT_BODY_BYTES
        {
            let Some(oldest) = self.checkpoints.pop_front() else {
                return;
            };
            retained -= oldest.history.input_len();
        }
        let Some(bytes) = self.bridge.retain_history(history.input_len()) else {
            return;
        };
        self.checkpoints.push_back(Checkpoint {
            id: id.to_owned(),
            lane: tag.lane.map(str::to_owned),
            request_id,
            history,
            _bytes: bytes,
        });
    }
}

// No queue on this listener. A client must see a terminal before sending
// another create. Close/disconnect stops the local read, not the provider.
async fn while_open<T>(socket: &mut ClientSocket, work: impl Future<Output = T>) -> Option<T> {
    tokio::pin!(work);
    loop {
        tokio::select! {
            biased;
            result = &mut work => return Some(result),
            next = socket.next_frame() => match next.map(|frame| frame.opcode()) {
                Ok(OpCode::Ping | OpCode::Pong) => (),
                _ => return None,
            },
        }
    }
}

async fn deliver(
    socket: &mut ClientSocket,
    key: &Key,
    mut tag: EventTag<'_>,
    reply: Reply,
    request: Option<&HostedTextRequest>,
    mut turn: Option<NativeTurn>,
    history: &mut SocketHistory,
) -> bool {
    let mut events = match reply {
        Reply::Http(response) => {
            // Only Relay-created HTTP error envelopes reach this path.
            let status = response.status().as_u16();
            let issue = response.extensions().get::<HostedServiceIssue>().copied();
            tag.request = response
                .headers()
                .get("x-request-id")
                .and_then(|id| Uuid::try_parse_ascii(id.as_bytes()).ok());
            let value = to_bytes(response.into_body(), 4096)
                .await
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .unwrap_or_default();
            let code = value["error"]["code"]
                .as_str()
                .unwrap_or("relay_unavailable");
            if code == "relay_outcome_pending" {
                history.forget(tag.lane);
            }
            return send(socket, tag.error_with_issue(status, code, None, issue)).await
                && status != 401;
        }
        Reply::WebSocket { request_id, events } => {
            tag.request = Some(request_id);
            events
        }
    };
    // Only possible or confirmed dispatch consumes this lane's parent. A
    // duplicate or rejected reservation must not discard a completed turn.
    history.forget(tag.lane);
    loop {
        let Some(next) = while_open(socket, events.recv()).await else {
            return false;
        };
        let Some(next) = next else {
            break;
        };
        let (mut event, terminal) = match next {
            SocketEvent::Output { value, terminal } => (value, terminal),
            SocketEvent::Error(PREVIOUS_RESPONSE_NOT_FOUND, _) => {
                return send(socket, tag.error(400, PREVIOUS_RESPONSE_NOT_FOUND, None)).await;
            }
            SocketEvent::Error(CONNECTION_LIMIT, _) => {
                close_at_connection_limit(socket, Some(&tag)).await;
                return false;
            }
            SocketEvent::Error(code, issue) => {
                return send(socket, tag.error_with_issue(503, code, None, issue)).await;
            }
        };
        if let (Some(kind), Some(request)) = (terminal, request) {
            // The pump forwards a terminal only after its evidence commits.
            if let Some(turn) = turn.take() {
                if kind == HostedTerminalKind::Completed {
                    history
                        .native
                        .record(key, &tag, &request.model, &event["response"], turn);
                }
            } else {
                history.terminal(&tag, request, &event["response"]);
            }
        }
        let expose_request = terminal.is_some() || event["type"] == "response.created";
        tag.apply(&mut event, expose_request);
        if !send(socket, event).await {
            return false;
        }
        if terminal.is_some() {
            return true;
        }
    }
    send(socket, tag.error(503, "relay_outcome_pending", None)).await
}

struct EventTag<'a> {
    lane: Option<&'a str>,
    request: Option<Uuid>,
}

impl<'a> EventTag<'a> {
    fn new(lane: Option<&'a str>) -> Self {
        Self {
            lane,
            request: None,
        }
    }

    fn apply(&self, event: &mut Value, expose_request: bool) {
        let fields = event.as_object_mut().expect("validated Responses event");
        fields.shift_remove("stream_id");
        fields.shift_remove("relay_request_id");
        if let Some(lane) = self.lane {
            fields.insert("stream_id".into(), json!(lane));
        }
        if expose_request && let Some(id) = self.request {
            fields.insert("relay_request_id".into(), json!(id));
        }
    }

    fn error(&self, status: u16, code: &str, param: Option<&str>) -> Value {
        self.error_with_issue(status, code, param, None)
    }

    fn error_with_issue(
        &self,
        status: u16,
        code: &str,
        param: Option<&str>,
        issue: Option<HostedServiceIssue>,
    ) -> Value {
        let message = super::protocol_http::explanation(code, issue);
        let error = if code == PREVIOUS_RESPONSE_NOT_FOUND {
            json!({"type":"invalid_request_error","code":code,
                "message":message,"param":"previous_response_id"})
        } else {
            json!({"type":"relay_error","code":code,"message":message,"param":param})
        };
        let mut event = json!({
            "type":"error", "status":status, "error":error
        });
        self.apply(&mut event, true);
        event
    }
}

async fn send(socket: &mut ClientSocket, event: Value) -> bool {
    matches!(
        timeout(WRITE_BUDGET, socket.send(Frame::text(event.to_string()))).await,
        Ok(Ok(()))
    )
}

async fn close_at_connection_limit(socket: &mut ClientSocket, turn: Option<&EventTag<'_>>) {
    let mut event = responses_websocket_limit_event();
    if let Some(tag) = turn {
        tag.apply(&mut event, true);
    }
    if send(socket, event).await {
        let close = Frame::close(CloseCode::Normal, "connection lifetime expired");
        let _ = timeout(WRITE_BUDGET, socket.send(close)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn history_budget() -> Arc<SocketBudget> {
        let turns = crate::inference::admission::Capacity::for_pool(
            Default::default(),
            Default::default(),
            1,
        );
        Arc::new(SocketBudget::new(Default::default(), 1, turns))
    }

    fn checkpoint(ledger: &mut SocketHistory, lane: &str, input: usize) {
        let body = serde_json::to_vec(&json!({
            "model":"fixture","input":"x".repeat(input),"max_output_tokens":16
        }))
        .unwrap();
        let request = HostedTextRequest::parse(&Uri::from_static("/v1/responses"), &body).unwrap();
        let tag = EventTag {
            lane: Some(lane),
            request: Some(Uuid::new_v4()),
        };
        ledger.terminal(
            &tag,
            &request,
            &json!({
                "id":format!("resp_{lane}"),"model":"fixture","status":"completed",
                "usage":{"output_tokens_details":{"reasoning_tokens":0}},
                "output":[{"type":"message","id":format!("msg_{lane}"),"role":"assistant",
                    "status":"completed","content":[{"type":"output_text","text":"OK","annotations":[]}]}]
            }),
        );
    }

    #[test]
    fn large_bridge_branches_share_the_same_history_budget() {
        let mut ledger = SocketHistory::new(history_budget());
        for lane in ["first", "second", "third"] {
            checkpoint(&mut ledger, lane, HOSTED_TEXT_BODY_BYTES / 3);
        }
        assert!(ledger.find("resp_first", Some("first")).is_none());
        assert!(ledger.find("resp_second", Some("second")).is_some());
        assert!(ledger.find("resp_third", Some("fork")).is_some());
        assert_eq!(ledger.checkpoints.len(), 2);
    }

    #[test]
    fn bridge_history_budget_is_shared_and_returned_on_close_or_replacement() {
        let bytes = history_budget();
        let reserve = bytes.retain_history(HOSTED_TEXT_BODY_BYTES - 1024).unwrap();
        let mut first = SocketHistory::new(bytes.clone());
        let mut second = SocketHistory::new(bytes.clone());
        checkpoint(&mut first, "first", 600);
        assert!(first.find("resp_first", Some("first")).is_some());
        checkpoint(&mut second, "second", 600);
        assert!(second.find("resp_second", Some("second")).is_none());
        drop(first);
        assert!(bytes.retain_history(1024).is_some());
        checkpoint(&mut second, "third", 600);
        assert!(second.find("resp_third", Some("third")).is_some());
        second.forget(Some("third"));
        drop(reserve);
        assert_eq!(bytes.history_usage(), Some((0, HOSTED_TEXT_BODY_BYTES)));
    }
}

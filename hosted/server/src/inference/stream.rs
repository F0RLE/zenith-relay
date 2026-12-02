use super::{
    PREVIOUS_RESPONSE_NOT_FOUND,
    admission::Permit,
    capture::Milestone,
    diagnostics::{Observation, RequestIds},
    message_thread_tag, protocol_http,
    routing::RunningStream,
    store::{Store, TerminalBinding},
};
use axum::{
    body::{Body, Bytes},
    http::{HeaderValue, header},
    response::Response,
};
use ring::hmac;
use serde_json::Value;
use std::{convert::Infallible, sync::Arc, time::Duration};
use tokio::{
    sync::mpsc,
    time::{Instant, timeout_at},
};
use tokio_stream::wrappers::ReceiverStream;
use zenith_relay_core::{
    WireApi,
    gateway::hosted::{
        HostedExecutionError, HostedGeminiContinuation, HostedStreamFrame, HostedStreamObservation,
        HostedTerminalKind, HostedUnknown,
    },
};

const SEND_BUDGET: Duration = Duration::from_secs(5);

pub(super) struct Continuations {
    pub thread_key: Option<hmac::Key>,
    pub gemini: Option<HostedGeminiContinuation>,
}

pub(super) enum Reply {
    Http(Response),
    WebSocket {
        request_id: uuid::Uuid,
        events: mpsc::Receiver<SocketEvent>,
    },
}

pub(super) enum SocketEvent {
    Output {
        value: Value,
        terminal: Option<HostedTerminalKind>,
    },
    Error(&'static str),
}

impl From<Response> for Reply {
    fn from(response: Response) -> Self {
        Self::Http(response)
    }
}

impl Reply {
    pub(super) fn into_http(self) -> Response {
        let Self::Http(response) = self else {
            unreachable!("HTTP generation uses HTTP delivery");
        };
        response
    }
}

#[derive(Clone, Copy)]
pub(super) enum Downstream {
    Http(WireApi),
    WebSocket,
}

pub(super) fn respond(
    store: Arc<Store>,
    ids: RequestIds,
    running: Box<RunningStream>,
    permit: Permit,
    started: std::time::Instant,
    downstream: Downstream,
    continuations: Continuations,
) -> Reply {
    let wire = match downstream {
        Downstream::Http(wire) => wire,
        Downstream::WebSocket => WireApi::Responses,
    };
    let pump = Pump {
        store,
        ids,
        running,
        permit,
        started,
        wire,
        continuations,
    };
    if matches!(downstream, Downstream::WebSocket) {
        return Reply::WebSocket {
            request_id: ids.1,
            events: pump.start::<Socket>(),
        };
    }
    let mut response = Response::new(Body::from_stream(ReceiverStream::new(pump.start::<Sse>())));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    response
        .headers_mut()
        .insert("x-accel-buffering", HeaderValue::from_static("no"));
    protocol_http::set_request_id(wire, &mut response, ids.1);
    Reply::Http(response)
}

trait Delivery {
    type Frame: Send + 'static;

    fn frame(frame: HostedStreamFrame) -> Option<Self::Frame>;
    fn error(wire: WireApi, rid: uuid::Uuid, code: &'static str, sequence: u64) -> Self::Frame;
}

struct Sse;

impl Delivery for Sse {
    type Frame = Result<Bytes, Infallible>;

    fn frame(frame: HostedStreamFrame) -> Option<Self::Frame> {
        (!frame.bytes.is_empty()).then_some(Ok(frame.bytes))
    }

    fn error(wire: WireApi, rid: uuid::Uuid, code: &'static str, sequence: u64) -> Self::Frame {
        let event = if wire == WireApi::Gemini {
            ""
        } else {
            "event: error\n"
        };
        let payload = error_payload(wire, rid, code, sequence);
        Ok(Bytes::from(format!("{event}data: {payload}\n\n")))
    }
}

struct Socket;

impl Delivery for Socket {
    type Frame = SocketEvent;

    fn frame(frame: HostedStreamFrame) -> Option<Self::Frame> {
        Some(SocketEvent::Output {
            value: frame.responses_event?,
            terminal: match frame.observation {
                HostedStreamObservation::Terminal { kind, .. } => Some(kind),
                _ => None,
            },
        })
    }

    fn error(_: WireApi, _: uuid::Uuid, code: &'static str, _: u64) -> Self::Frame {
        SocketEvent::Error(code)
    }
}

struct Pump {
    store: Arc<Store>,
    ids: RequestIds,
    running: Box<RunningStream>,
    permit: Permit,
    started: std::time::Instant,
    wire: WireApi,
    continuations: Continuations,
}

impl Pump {
    fn start<D: Delivery + 'static>(self) -> mpsc::Receiver<D::Frame> {
        // Bound backpressure even when a client keeps the connection but stops reading.
        let (tx, rx) = mpsc::channel(1);
        tokio::spawn(pump::<D>(self, tx));
        rx
    }
}

async fn pump<D: Delivery>(pump: Pump, tx: mpsc::Sender<D::Frame>) {
    let Pump {
        store,
        ids,
        running,
        permit: _permit,
        started,
        wire,
        continuations,
    } = pump;
    let mut stream = *running;
    let websocket = stream.upstream.is_websocket();
    let deadline = stream.deadline;
    let (offer, rid, aid) = ids;
    let error = |code, sequence| D::error(wire, rid, code, sequence);
    let mut first = true;
    let stop = loop {
        if Instant::now() >= deadline {
            break Observation::StreamDeadline;
        }
        // If a terminal is already available, capture it even if the client just left.
        let next = tokio::select! {
            biased;
            result = timeout_at(deadline, stream.upstream.next_frame()) => result,
            _ = tx.closed() => break Observation::DeliveryClosed,
        };
        let frame = match next {
            Ok(Ok(Some(frame))) => frame,
            Ok(Ok(None)) => {
                break Observation::Execution(
                    HostedExecutionError::OutcomeUnknown(HostedUnknown::MissingTerminal),
                    true,
                );
            }
            Ok(Err(error)) => break Observation::Execution(error, true),
            Err(_) => break Observation::StreamDeadline,
        };
        if std::mem::take(&mut first) {
            store.milestone(rid, aid, Milestone::FirstStreamFrame);
        }
        let observation = frame.observation;
        let output = D::frame(frame);
        match observation {
            HostedStreamObservation::None => (),
            HostedStreamObservation::Usage(usage) => {
                stream.upstream.mark_read_pause();
                if store.stream_usage(offer, rid, aid, usage).await.is_err() {
                    break Observation::EvidenceUnavailable;
                }
            }
            HostedStreamObservation::Terminal {
                kind,
                usage,
                generation,
                ..
            } => {
                if kind == HostedTerminalKind::Failed {
                    store.diagnostics.record(ids, Observation::UpstreamFailed);
                }
                let sequence = stream.upstream.next_sequence_number();
                let message_thread = continuations
                    .thread_key
                    .as_ref()
                    .zip(stream.upstream.message_thread_id())
                    .map(|(key, id)| message_thread_tag(key, id));
                let terminal = TerminalBinding::for_reply(
                    message_thread,
                    continuations
                        .gemini
                        .zip(stream.upstream.gemini_continuation_token()),
                    stream.affinity,
                );
                // The supplier has finished; an unread response must not retain its local slot.
                drop(stream);
                let applied = store
                    .apply_terminal(ids, kind.as_str(), usage, started, generation, terminal)
                    .await;
                let output = match (applied, kind) {
                    (false, _) => Some(error("relay_outcome_pending", sequence)),
                    (true, HostedTerminalKind::Failed) => {
                        Some(error("relay_upstream_failed", sequence))
                    }
                    (true, _) => output,
                };
                if let Some(output) = output
                    && let Err(stop) = send(&tx, Instant::now() + SEND_BUDGET, output).await
                {
                    store.diagnostics.record(ids, stop);
                }
                return;
            }
        }
        let Some(output) = output else {
            continue;
        };
        // Backpressure can delay reading the next upstream chunk.
        if tx.capacity() == 0 {
            stream.upstream.mark_read_pause();
        }
        if let Err(stop) = send(&tx, deadline, output).await {
            break stop;
        }
    };
    // Closing downstream delivery cancels local reads, not the provider's execution.
    let sequence = stream.upstream.next_sequence_number();
    drop(stream);
    store.milestone(rid, aid, Milestone::RequestInterrupted);
    store.diagnostics.record(ids, stop);
    let _ = store.reconcile(offer, rid, aid, "unknown").await;
    let code = match stop {
        Observation::Execution(
            HostedExecutionError::OutcomeUnknown(HostedUnknown::SocketPreviousResponseMissing),
            _,
        ) if websocket => PREVIOUS_RESPONSE_NOT_FOUND,
        Observation::Execution(
            HostedExecutionError::OutcomeUnknown(HostedUnknown::SocketConnectionLimit),
            _,
        ) if websocket => zenith_relay_core::error_codes::WEBSOCKET_CONNECTION_LIMIT,
        Observation::Execution(
            HostedExecutionError::OutcomeUnknown(HostedUnknown::MessagesOverloaded),
            _,
        ) => "overloaded_error",
        _ => "relay_outcome_pending",
    };
    let _ = send(&tx, Instant::now() + SEND_BUDGET, error(code, sequence)).await;
}

async fn send<T>(tx: &mpsc::Sender<T>, deadline: Instant, frame: T) -> Result<(), Observation> {
    match timeout_at(deadline.min(Instant::now() + SEND_BUDGET), tx.send(frame)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(_)) => Err(Observation::DeliveryClosed),
        Err(_) => Err(Observation::DeliveryBackpressure),
    }
}

fn error_payload(wire: WireApi, rid: uuid::Uuid, code: &'static str, sequence: u64) -> Value {
    match (wire, code) {
        (WireApi::Responses, _) => serde_json::json!({
            "type":"error","code":code,"message":code,"param":null,"sequence_number":sequence
        }),
        (WireApi::Messages, "overloaded_error") => serde_json::json!({
            "type":"error",
            "error":{"type":"overloaded_error","message":"Overloaded"},
            "request_id":rid
        }),
        _ => protocol_http::error_payload(wire, 503, code, Some(rid)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_stalled_receiver_cannot_queue_a_second_frame() {
        let (tx, mut rx) = mpsc::channel(1);
        let deadline = Instant::now() + Duration::from_millis(40);
        assert!(
            send(&tx, deadline, Bytes::from_static(b"first"))
                .await
                .is_ok()
        );
        assert!(matches!(
            send(&tx, deadline, Bytes::from_static(b"extra")).await,
            Err(Observation::DeliveryBackpressure)
        ));
        assert_eq!(rx.try_recv().unwrap(), "first");
        assert!(rx.try_recv().is_err());
        drop(rx);
        assert!(matches!(
            send(&tx, Instant::now() + SEND_BUDGET, Bytes::new()).await,
            Err(Observation::DeliveryClosed)
        ));
    }
}

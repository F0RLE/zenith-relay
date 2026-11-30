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
use std::{convert::Infallible, sync::Arc, time::Duration};
use tokio::{
    sync::mpsc,
    time::{Instant, timeout_at},
};
use tokio_stream::wrappers::ReceiverStream;
use zenith_relay_core::{
    WireApi,
    gateway::hosted::{
        HostedExecutionError, HostedGeminiContinuation, HostedStreamObservation,
        HostedTerminalKind, HostedUnknown,
    },
};

const SEND_BUDGET: Duration = Duration::from_secs(5);
pub(super) const UPSTREAM_WEBSOCKET: &str = "x-relay-internal-upstream-websocket";

pub(super) struct Continuations {
    pub thread_key: Option<hmac::Key>,
    pub gemini: Option<HostedGeminiContinuation>,
}

pub(super) fn respond(
    store: Arc<Store>,
    ids: RequestIds,
    running: Box<RunningStream>,
    permit: Permit,
    started: std::time::Instant,
    wire: WireApi,
    continuations: Continuations,
) -> Response {
    // Backpressure is bounded even when the caller keeps the connection but stops reading.
    let (tx, rx) = mpsc::channel(1);
    let websocket = running.upstream.is_websocket();
    tokio::spawn(async move {
        let _permit = permit;
        pump(&store, ids, *running, tx, started, wire, continuations).await;
    });
    let mut response = Response::new(Body::from_stream(ReceiverStream::new(rx)));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(if websocket {
            "application/json"
        } else {
            "text/event-stream"
        }),
    );
    if websocket {
        response
            .headers_mut()
            .insert(UPSTREAM_WEBSOCKET, HeaderValue::from_static("1"));
    }
    response
        .headers_mut()
        .insert("x-accel-buffering", HeaderValue::from_static("no"));
    protocol_http::set_request_id(wire, &mut response, ids.1);
    response
}

type Sender = mpsc::Sender<Result<Bytes, Infallible>>;

async fn pump(
    store: &Store,
    ids: RequestIds,
    mut stream: RunningStream,
    tx: Sender,
    started: std::time::Instant,
    wire: WireApi,
    continuations: Continuations,
) {
    let websocket = stream.upstream.is_websocket();
    let deadline = stream.deadline;
    let (offer, rid, aid) = ids;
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
        match frame.observation {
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
                let bytes = match (applied, kind) {
                    (false, _) => {
                        error_frame(wire, rid, "relay_outcome_pending", sequence, websocket)
                    }
                    (true, HostedTerminalKind::Failed) => {
                        error_frame(wire, rid, "relay_upstream_failed", sequence, websocket)
                    }
                    (true, _) => frame.bytes,
                };
                if let Err(stop) = send(&tx, Instant::now() + SEND_BUDGET, bytes).await {
                    store.diagnostics.record(ids, stop);
                }
                return;
            }
        }
        if frame.bytes.is_empty() {
            continue;
        }
        // Backpressure can delay reading the next upstream chunk.
        if tx.capacity() == 0 {
            stream.upstream.mark_read_pause();
        }
        if let Err(stop) = send(&tx, deadline, frame.bytes).await {
            break stop;
        }
    };
    // Closing our HTTP body cancels local reads. It does not prove what the supplier did.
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
    let _ = send(
        &tx,
        Instant::now() + SEND_BUDGET,
        error_frame(wire, rid, code, sequence, websocket),
    )
    .await;
}

async fn send(tx: &Sender, deadline: Instant, bytes: Bytes) -> Result<(), Observation> {
    match timeout_at(
        deadline.min(Instant::now() + SEND_BUDGET),
        tx.send(Ok(bytes)),
    )
    .await
    {
        Ok(Ok(())) => Ok(()),
        Ok(Err(_)) => Err(Observation::DeliveryClosed),
        Err(_) => Err(Observation::DeliveryBackpressure),
    }
}

fn error_frame(
    wire: WireApi,
    rid: uuid::Uuid,
    code: &'static str,
    sequence: u64,
    websocket: bool,
) -> Bytes {
    let data = match (wire, code) {
        (WireApi::Responses, _) => serde_json::json!({
            "type":"error","code":code,"message":code,"param":null,"sequence_number":sequence
        }),
        (WireApi::Messages, "overloaded_error") => serde_json::json!({
            "type":"error",
            "error":{"type":"overloaded_error","message":"Overloaded"},
            "request_id":rid
        }),
        _ => protocol_http::error_payload(wire, 503, code, Some(rid)),
    };
    if websocket {
        return Bytes::from(data.to_string());
    }
    let event = if wire == WireApi::Gemini {
        ""
    } else {
        "event: error\n"
    };
    Bytes::from(format!("{event}data: {data}\n\n"))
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
        assert_eq!(rx.try_recv().unwrap().unwrap(), "first");
        assert!(rx.try_recv().is_err());
        drop(rx);
        assert!(matches!(
            send(&tx, Instant::now() + SEND_BUDGET, Bytes::new()).await,
            Err(Observation::DeliveryClosed)
        ));
    }
}

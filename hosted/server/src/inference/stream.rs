use super::{
    PREVIOUS_RESPONSE_NOT_FOUND, RequestIds,
    admission::Permit,
    capture::Milestone,
    diagnostics::Observation,
    message_thread_tag, protocol_http,
    routing::RunningStream,
    store::{ReconcileAction, Store, TerminalBinding},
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
        HostedExecutionError, HostedGeminiContinuation, HostedServiceIssue, HostedStreamFrame,
        HostedStreamObservation, HostedTerminalKind, HostedUnknown,
    },
};

const SEND_BUDGET: Duration = Duration::from_secs(5);

pub(super) struct Continuations {
    pub thread_key: Option<hmac::Key>,
    pub gemini: Option<HostedGeminiContinuation>,
    pub sample: Option<super::sizing::Sample>,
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
    Error(&'static str, Option<HostedServiceIssue>),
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
            request_id: ids.request,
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
    protocol_http::set_request_id(wire, &mut response, ids.request);
    Reply::Http(response)
}

trait Delivery {
    type Frame: Send + 'static;

    fn frame(frame: HostedStreamFrame) -> Option<Self::Frame>;
    fn error(
        wire: WireApi,
        rid: uuid::Uuid,
        code: &'static str,
        sequence: u64,
        issue: Option<HostedServiceIssue>,
    ) -> Self::Frame;
}

struct Sse;

impl Delivery for Sse {
    type Frame = Result<Bytes, Infallible>;

    fn frame(frame: HostedStreamFrame) -> Option<Self::Frame> {
        (!frame.bytes.is_empty()).then_some(Ok(frame.bytes))
    }

    fn error(
        wire: WireApi,
        rid: uuid::Uuid,
        code: &'static str,
        sequence: u64,
        issue: Option<HostedServiceIssue>,
    ) -> Self::Frame {
        let event = if matches!(wire, WireApi::Gemini | WireApi::ChatCompletions) {
            ""
        } else {
            "event: error\n"
        };
        let payload = error_payload(wire, rid, code, sequence, issue);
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

    fn error(
        _: WireApi,
        _: uuid::Uuid,
        code: &'static str,
        _: u64,
        issue: Option<HostedServiceIssue>,
    ) -> Self::Frame {
        SocketEvent::Error(code, issue)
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
    let (rid, aid) = (ids.request, ids.attempt);
    let error = |code, sequence, issue| D::error(wire, rid, code, sequence, issue);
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
            Ok(Err(error)) => {
                stream.slot.error(error);
                break Observation::Execution(error, true);
            }
            Err(_) => break Observation::StreamDeadline,
        };
        if std::mem::take(&mut first) {
            store.milestone(rid, aid, Milestone::FirstStreamFrame);
        }
        let observation = frame.observation;
        if let Some(turn) = &mut stream.observation {
            turn.text(started, stream.upstream.text_chunk_at());
            if let HostedStreamObservation::Terminal { usage, .. } = observation {
                turn.terminal(usage);
            }
        }
        let issue = frame.failure_issue();
        let output = D::frame(frame);
        match observation {
            HostedStreamObservation::None => (),
            HostedStreamObservation::Usage(usage) => {
                stream.upstream.mark_read_pause();
                stream.slot.read_pause();
                if store.stream_usage(ids, usage).await.is_err() {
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
                    stream.upstream.take_conversion_commit(),
                );
                // The supplier has finished; an unread response must not retain its local slot.
                stream.slot.terminal(kind, generation);
                drop(stream);
                let accounting = store
                    .apply_terminal(
                        ids,
                        started,
                        generation,
                        super::store::Terminal {
                            kind,
                            usage,
                            binding: terminal,
                            sample: continuations.sample,
                        },
                    )
                    .await;
                let output = match (accounting.permits_terminal(), kind) {
                    (false, _) => Some(error("relay_outcome_pending", sequence, issue)),
                    (true, HostedTerminalKind::Failed) => {
                        Some(error("relay_upstream_failed", sequence, issue))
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
            stream.slot.read_pause();
        }
        if let Err(stop) = send(&tx, deadline, output).await {
            break stop;
        }
    };
    // Closing downstream delivery cancels local reads, not the provider's execution.
    let sequence = stream.upstream.next_sequence_number();
    if !websocket && stream.upstream.responses_setup_only() {
        store.metrics.setup_interrupted();
    }
    drop(stream);
    store.milestone(rid, aid, Milestone::RequestInterrupted);
    store.diagnostics.record(ids, stop);
    if let Observation::Execution(error, _) = stop {
        store.record_route_error(ids, error).await;
    }
    let _ = store.reconcile(ids, ReconcileAction::Unknown).await;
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
        error(code, sequence, stop.service_issue()),
    )
    .await;
}

async fn send<T>(tx: &mpsc::Sender<T>, deadline: Instant, frame: T) -> Result<(), Observation> {
    match timeout_at(deadline.min(Instant::now() + SEND_BUDGET), tx.send(frame)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(_)) => Err(Observation::DeliveryClosed),
        Err(_) => Err(Observation::DeliveryBackpressure),
    }
}

fn error_payload(
    wire: WireApi,
    rid: uuid::Uuid,
    code: &'static str,
    sequence: u64,
    issue: Option<HostedServiceIssue>,
) -> Value {
    match (wire, code) {
        (WireApi::Responses, _) => serde_json::json!({
            "type":"error","code":code,"message":protocol_http::explanation(code, issue),"param":null,"sequence_number":sequence
        }),
        (WireApi::Messages, "overloaded_error") => serde_json::json!({
            "type":"error",
            "error":{"type":"overloaded_error","message":"Overloaded"},
            "request_id":rid
        }),
        (WireApi::GeminiInteractions, _) => serde_json::json!({
            "event_type":"error","error":{"code":code,"message":protocol_http::explanation(code, issue)}
        }),
        _ => protocol_http::error_payload(wire, 503, code, Some(rid), issue),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn response_deadlines_explain_the_wait_without_claiming_non_execution() {
        for stop in [
            Observation::ExecutionDeadline,
            Observation::StreamDeadline,
            Observation::Execution(
                HostedExecutionError::OutcomeUnknown(HostedUnknown::ReadTimeout),
                true,
            ),
        ] {
            let issue = stop.service_issue();
            assert_eq!(issue, Some(HostedServiceIssue::Timeout));
            let text = protocol_http::explanation("relay_outcome_pending", issue);
            assert!(text.contains("timed out") && text.contains("may have run"));
        }
        for stop in [
            Observation::DeliveryClosed,
            Observation::DeliveryBackpressure,
            Observation::Execution(
                HostedExecutionError::OutcomeUnknown(HostedUnknown::ReadInterrupted),
                true,
            ),
        ] {
            assert_eq!(stop.service_issue(), None);
        }
    }

    #[test]
    fn service_issue_preserves_stream_outcome_and_sequence() {
        let id = uuid::Uuid::new_v4();
        let issue = Some(HostedServiceIssue::Daily);
        for (code, warning) in [
            ("relay_outcome_pending", "may have run"),
            ("relay_upstream_failed", "partial"),
        ] {
            let event = error_payload(WireApi::Responses, id, code, 17, issue);
            assert_eq!(event["code"], code);
            assert_eq!(event["sequence_number"], 17);
            let text = event["message"].as_str().unwrap();
            assert!(text.contains("daily quota") && text.contains(warning));
            let event = Socket::error(WireApi::Responses, id, code, 17, issue);
            assert!(matches!(event, SocketEvent::Error(c, i) if c == code && i == issue));
        }
    }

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

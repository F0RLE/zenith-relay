use super::{RequestIds, WorkerDatabase, admission::OptionalWrites};
use sqlx::PgPool;
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::mpsc;
use uuid::Uuid;
use zenith_relay_core::{
    error_codes as core,
    gateway::hosted::{ClaimError, HostedExecutionError, HostedServiceIssue, HostedUnknown},
};

mod conversation;
pub(super) use conversation::TurnObservation;

// Fixed-size observations only: cap retained payload as well as item count.
// A heap-owning field would invalidate this budget.
const QUEUE: usize = super::optional_queue_capacity::<Pending>(128, 16 * 1024);
const WRITE_BUDGET: Duration = Duration::from_millis(250);
const LOG_INTERVAL_SECS: u64 = 60;

#[derive(Clone, Copy)]
pub(super) enum Observation {
    Execution(HostedExecutionError, bool),
    ExecutionDeadline,
    StreamDeadline,
    DeliveryClosed,
    DeliveryBackpressure,
    UpstreamFailed,
    EvidenceUnavailable,
    SettlementDeferred,
}

impl Observation {
    pub(super) fn service_issue(self) -> Option<HostedServiceIssue> {
        match self {
            Self::Execution(error, _) => error.service_issue(),
            Self::ExecutionDeadline | Self::StreamDeadline => Some(HostedServiceIssue::Timeout),
            _ => None,
        }
    }

    fn fields(self) -> (&'static str, Option<i16>) {
        use HostedExecutionError as E;
        let code = match self {
            Self::Execution(E::Cooldown(_) | E::ProviderLimit { .. }, _) => {
                return (core::UPSTREAM_STATUS, Some(429));
            }
            Self::Execution(
                E::UpstreamStatus(status)
                | E::ServiceStatus { status, .. }
                | E::MessageThreadRejected { status, .. },
                _,
            ) => {
                return (
                    core::UPSTREAM_STATUS,
                    (100..=599).contains(&status).then_some(status as i16),
                );
            }
            Self::Execution(E::Claim(ClaimError::Unconfirmed | ClaimError::AlreadyClaimed), _) => {
                "hosted_dispatch_unconfirmed"
            }
            Self::Execution(E::Claim(_) | E::Unavailable, _) => "hosted_dispatch_unavailable",
            Self::Execution(E::GeminiContinuationUnavailable, _) => {
                super::GEMINI_CONTINUATION_UNAVAILABLE
            }
            Self::Execution(E::InvalidRequest | E::ResponseContinuationUnavailable, _) => {
                core::ADAPTER_INVALID_REQUEST
            }
            Self::Execution(E::OutcomeUnknown(unknown), streaming) => match unknown {
                HostedUnknown::SendUnconfirmed => core::UPSTREAM_TRANSPORT_REQUEST,
                HostedUnknown::ReadInterrupted => core::UPSTREAM_TRANSPORT_BODY,
                HostedUnknown::ReadTimeout => core::UPSTREAM_TRANSPORT_TIMEOUT,
                HostedUnknown::MissingTerminal => "hosted_terminal_missing",
                HostedUnknown::ServiceIssue(_) => core::UPSTREAM_TERMINAL,
                HostedUnknown::SocketPreviousResponseMissing => {
                    "upstream_previous_response_not_found"
                }
                HostedUnknown::SocketConnectionLimit => core::UPSTREAM_WEBSOCKET_CONNECTION_LIMIT,
                HostedUnknown::MessagesOverloaded => "messages_overloaded",
                HostedUnknown::ResponseLimit => "hosted_response_limit",
                HostedUnknown::InvalidResponse if streaming => {
                    core::ADAPTER_UPSTREAM_STREAM_INVALID
                }
                HostedUnknown::InvalidResponse => core::ADAPTER_UPSTREAM_RESPONSE_INVALID,
            },
            Self::ExecutionDeadline => "hosted_execution_deadline",
            Self::StreamDeadline => "hosted_stream_deadline",
            Self::DeliveryClosed => "hosted_delivery_closed",
            Self::DeliveryBackpressure => "hosted_delivery_backpressure",
            Self::UpstreamFailed => core::UPSTREAM_TERMINAL,
            Self::EvidenceUnavailable => "hosted_evidence_unavailable",
            Self::SettlementDeferred => "hosted_settlement_deferred",
        };
        (code, None)
    }
}

enum Pending {
    Failure {
        ids: RequestIds,
        observation: Observation,
        occurred_ms: Option<i64>,
    },
    Conversation(conversation::Sample),
}

impl Pending {
    async fn write(self, pool: &PgPool, worker: Uuid) -> Result<bool, sqlx::Error> {
        match self {
            Self::Failure {
                ids,
                observation,
                occurred_ms,
            } => {
                let (code, status) = observation.fields();
                sqlx::query_scalar(
                    "SELECT relay_hosted.record_request_diagnostic($1,$2,$3,$4,$5,$6)",
                )
                .bind(ids.offer)
                .bind(ids.request)
                .bind(ids.attempt)
                .bind(code)
                .bind(status)
                .bind(occurred_ms)
                .fetch_one(pool)
                .await
            }
            Self::Conversation(sample) => sample.write(pool, worker).await,
        }
    }
}

pub(super) struct DropNotice {
    start: Instant,
    after: AtomicU64,
    message: &'static str,
}

impl DropNotice {
    pub fn new(message: &'static str) -> Self {
        Self {
            start: Instant::now(),
            after: AtomicU64::new(0),
            message,
        }
    }

    pub fn emit(&self) {
        let now = self.start.elapsed().as_secs();
        let next = self.after.load(Ordering::Relaxed);
        if now >= next
            && self
                .after
                .compare_exchange(
                    next,
                    now.saturating_add(LOG_INTERVAL_SECS),
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                )
                .is_ok()
        {
            eprintln!("relay-hosted: {}", self.message);
        }
    }
}

/// One bounded best-effort writer per ingress. It never owns a request,
/// route permit, or accounting transaction.
#[derive(Clone)]
pub(super) struct DiagnosticSink {
    queue: mpsc::Sender<Pending>,
    drops: Arc<DropNotice>,
    writes: Arc<OptionalWrites>,
}

impl DiagnosticSink {
    pub fn start(db: Arc<WorkerDatabase>, writes: Arc<OptionalWrites>) -> Self {
        let (queue, mut pending) = mpsc::channel::<Pending>(QUEUE);
        let drops = Arc::new(DropNotice::new("optional request diagnostics incomplete"));
        let notice = drops.clone();
        let writer = writes.clone();
        tokio::spawn(async move {
            // Two ingress workers can live in one process but do not share
            // their volatile replay state. A cloned router keeps this writer.
            let worker = Uuid::new_v4();
            while let Some(event) = pending.recv().await {
                if writer.skip_event() {
                    continue;
                }
                if !matches!(
                    tokio::time::timeout(WRITE_BUDGET, db.limited(event.write(&db.pool, worker)))
                        .await,
                    Ok(Ok(true))
                ) {
                    writer.unconfirmed();
                    notice.emit();
                }
            }
        });
        Self {
            queue,
            drops,
            writes,
        }
    }

    pub fn record(&self, ids: RequestIds, observation: Observation) {
        let occurred_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok());
        self.enqueue(Pending::Failure {
            ids,
            observation,
            occurred_ms,
        });
    }

    fn enqueue(&self, record: Pending) {
        if self.queue.try_send(record).is_err() {
            self.writes.rejected();
            self.drops.emit();
        }
    }
}

#[cfg(test)]
#[test]
fn optional_queue_counts_each_rejected_event_even_when_notices_are_throttled() {
    let (queue, receiver) = mpsc::channel(1);
    let sink = DiagnosticSink {
        queue,
        drops: Arc::new(DropNotice::new("fixture diagnostic queue full")),
        writes: super::admission::Capacity::default().optional_writes(),
    };
    let record = || sink.record(Default::default(), Observation::DeliveryClosed);
    record();
    record(); // full
    drop(receiver);
    record(); // closed
    assert!(sink.writes.paused()); // checking a gauge is not another loss
    let mut metrics = String::new();
    sink.writes.write_metrics(&mut metrics);
    assert!(metrics.contains("relay_hosted_text_optional_incomplete_total{reason=\"queue\"} 2\n"));
    assert!(metrics.contains("relay_hosted_text_optional_incomplete_total{reason=\"paused\"} 0\n"));
}

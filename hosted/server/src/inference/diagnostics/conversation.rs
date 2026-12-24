use super::{DiagnosticSink, Pending};
use sqlx::PgPool;
use std::{sync::OnceLock, time::Instant};
use uuid::Uuid;
use zenith_relay_core::{
    WireApi,
    gateway::hosted::{HostedSendObservation, HostedUsage},
};

// One short-lived guard per selected route. A refused reservation has no
// physical write and emits nothing. Cancellation still drops an observed send.
pub(in crate::inference) struct TurnObservation {
    sink: DiagnosticSink,
    request: Uuid,
    attempt: Uuid,
    tag: [u8; 32],
    wire: WireApi,
    bridge_replay: bool,
    first: OnceLock<HostedSendObservation>,
    retry: OnceLock<i32>,
    usage: HostedUsage,
    first_token_ms: Option<i32>,
}

impl TurnObservation {
    pub(in crate::inference) fn new(
        sink: &DiagnosticSink,
        admission: &crate::inference::routing::Admission,
        wire: WireApi,
    ) -> Option<Self> {
        let tag = admission.observation?;
        Some(Self {
            sink: sink.clone(),
            request: admission.rid,
            attempt: admission.aid,
            tag,
            wire,
            bridge_replay: admission.bridge_replay,
            first: OnceLock::new(),
            retry: OnceLock::new(),
            usage: HostedUsage::default(),
            first_token_ms: None,
        })
    }

    pub(in crate::inference) fn sent(&self, mut send: HostedSendObservation) {
        if self.bridge_replay && send.delivery == "full" {
            send.delivery = "replay";
        }
        if self.first.set(send).is_err()
            && send.encoding == "identity"
            && let Ok(bytes) = i32::try_from(send.body_bytes)
        {
            let _ = self.retry.set(bytes);
        }
    }

    pub(in crate::inference) fn text(&mut self, start: Instant, at: Option<Instant>) {
        if self.first_token_ms.is_none() {
            self.first_token_ms = at
                .and_then(|at| at.checked_duration_since(start))
                .and_then(|d| i32::try_from(d.as_millis()).ok());
        }
    }

    pub(in crate::inference) fn terminal(&mut self, usage: HostedUsage) {
        self.usage = usage;
    }
}

impl Drop for TurnObservation {
    fn drop(&mut self) {
        let Some(first) = self.first.get() else {
            return;
        };
        self.sink.enqueue(Pending::Conversation(Sample {
            request: self.request,
            attempt: self.attempt,
            tag: self.tag,
            wire: self.wire,
            first: *first,
            retry: self.retry.get().copied(),
            reads: self.usage.measured_cache().map(|(_, reads)| reads),
            writes: self.usage.measured_writes(),
            first_token_ms: self.first_token_ms,
        }));
    }
}

pub(super) struct Sample {
    request: Uuid,
    attempt: Uuid,
    tag: [u8; 32],
    wire: WireApi,
    first: HostedSendObservation,
    retry: Option<i32>,
    reads: Option<i64>,
    writes: Option<i64>,
    first_token_ms: Option<i32>,
}

impl Sample {
    pub(super) async fn write(self, pool: &PgPool, worker: Uuid) -> Result<bool, sqlx::Error> {
        let (Ok(raw), Ok(body)) = (
            i32::try_from(self.first.uncompressed_bytes),
            i32::try_from(self.first.body_bytes),
        ) else {
            return Ok(false);
        };
        sqlx::query_scalar(
            "SELECT relay_hosted.record_conversation_sample($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)",
        )
        .bind(self.request)
        .bind(self.attempt)
        .bind(self.tag.as_slice())
        .bind(worker)
        .bind(self.wire.as_str())
        .bind(self.first.delivery)
        .bind(self.first.encoding)
        .bind(raw)
        .bind(body)
        .bind(self.retry)
        .bind(self.reads)
        .bind(self.writes)
        .bind(self.first_token_ms)
        .fetch_one(pool)
        .await
    }
}

use super::{
    HostedTextRequest, Key, RequestIds, SourceBinding, WorkerDatabase,
    admission::Capacity,
    cache_affinity::{self, Hint, Warm},
    capture::{Capture, Milestone},
    diagnostics::{DiagnosticSink, Observation},
    dispatch_queue::{DispatchQueue, Turn},
};
use crate::config::CaptureLimits;
use ring::hmac;
use serde::Deserialize;
use sqlx::{
    PgConnection, Postgres, pool::PoolConnection, postgres::PgArguments, query::QueryAs,
    types::Json,
};
use std::{
    future::Future,
    pin::Pin,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::time::Instant as AsyncInstant;
use uuid::Uuid;
use zenith_relay_core::{
    gateway::hosted::{
        ClaimError, HostedAttempt, HostedDispatchAuthority, HostedExecutionError,
        HostedGeminiContinuation, HostedGeminiToken, HostedGeneration, HostedTerminalKind,
        HostedUsage,
    },
    scheduler::rotation::RotationMode,
};

#[cfg(all(test, feature = "statement-metrics-tests"))]
mod projection_cost;
mod reservation;
use reservation::ReservationRow;
pub(super) use reservation::{Repeat, Reservation, ReservationOutcome};

#[derive(Deserialize)]
pub(super) struct Route {
    pub item: Uuid,
    #[serde(default)]
    pub api_slots: Option<u32>,
    pub account: Option<super::account_rotation::Account>,
    /// Funding evidence only. A vault grant never uses the account bridge.
    #[serde(default)]
    pub included_grant: bool,
    #[serde(flatten)]
    pub(super) supplier: SourceBinding,
    pub model: String,
    pub input_bytes: usize,
    pub rate_revision: i64,
    pub cost: u64,
    pub rank_cost: Option<u64>,
    pub busy: bool,
    pub priority: i32,
}

#[derive(Deserialize)]
pub(super) struct Candidates {
    pub scope: Uuid,
    pub warm: Option<Warm>,
    pub mode: RotationMode,
    pub workspace_busy: bool,
    pub started_us: i64,
    pub rank_us: i64,
    pub live_ms: Option<u64>,
    pub preceded: bool,
    #[serde(default)]
    pub deferred: bool,
    pub items: Vec<Route>,
}

pub(super) struct Claim<'a> {
    pub observation: Option<&'a super::diagnostics::TurnObservation>,
    pub http_received: Option<AsyncInstant>,
    pub store: &'a Store,
    pub proxy: Option<&'a crate::outbound::pressure::Route>,
    pub route: &'a Route,
    pub turn: &'a Turn<'a>,
    pub slot: &'a super::routing::Slot,
    pub retained: Option<bool>,
}

pub(super) struct Terminal {
    pub kind: HostedTerminalKind,
    pub usage: HostedUsage,
    pub binding: TerminalBinding,
    pub sample: Option<super::sizing::Sample>,
}

pub(super) enum TerminalBinding {
    Plain,
    Conversion(Box<zenith_relay_core::gateway::hosted::HostedConversionCommit>),
    MessageThread(hmac::Tag),
    Gemini {
        fingerprint: [u8; 32],
        exhausted: bool,
    },
    CacheHint(Hint),
}

impl TerminalBinding {
    pub fn for_reply(
        thread: Option<hmac::Tag>,
        gemini: Option<(HostedGeminiContinuation, HostedGeminiToken)>,
        affinity: Option<Hint>,
        conversion: Option<Box<zenith_relay_core::gateway::hosted::HostedConversionCommit>>,
    ) -> Self {
        if let Some((context, token)) = gemini {
            Self::Gemini {
                fingerprint: context.bind(token),
                exhausted: token.exhausted,
            }
        } else if let Some(tag) = thread {
            Self::MessageThread(tag)
        } else if let Some(commit) = conversion {
            Self::Conversion(commit)
        } else if let Some(hint) = affinity {
            Self::CacheHint(hint)
        } else {
            Self::Plain
        }
    }
}

pub(super) struct Store {
    pub db: Arc<WorkerDatabase>,
    pub proxies: Arc<crate::outbound::pressure::Monitor>,
    pub origin: String,
    pub sealing: hmac::Key,
    pub diagnostics: DiagnosticSink,
    pub dispatch_queue: Arc<DispatchQueue>,
    pub metrics: Arc<super::routing::Metrics>,
    pub sizing: Option<super::sizing::Forecast>,
    capture: Option<Capture>,
}

#[derive(Clone, Copy)]
pub(super) enum ReconcileAction {
    ReleaseIfUnclaimed,
    Unknown,
    Deadline,
}

impl ReconcileAction {
    fn as_str(self) -> &'static str {
        match self {
            Self::ReleaseIfUnclaimed => "not_sent",
            Self::Unknown => "unknown",
            Self::Deadline => "deadline",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Reconciliation {
    Settled,
    Released,
    Pending,
    Unconfirmed,
}

impl Reconciliation {
    /// A recorded terminal can be delivered before the final charge is known.
    pub fn permits_terminal(self) -> bool {
        matches!(self, Self::Settled | Self::Pending)
    }
}

pub(super) struct TextReservation<'a> {
    pub key: &'a Key,
    pub operation: Option<&'a hmac::Tag>,
    pub stable: &'a hmac::Tag,
    pub seal: &'a hmac::Tag,
    pub text: &'a HostedTextRequest,
}

impl TextReservation<'_> {
    // The three reservation routines share their first ten SQL parameters.
    fn bind<'q, O>(
        &'q self,
        origin: &'q str,
        query: QueryAs<'q, Postgres, O, PgArguments>,
    ) -> QueryAs<'q, Postgres, O, PgArguments> {
        query
            .bind(origin)
            .bind(self.key.id)
            .bind(self.key.proof.as_ref())
            .bind(self.operation.map(AsRef::as_ref))
            .bind(self.stable.as_ref())
            .bind(self.seal.as_ref())
            .bind(&self.text.model)
            .bind(self.text.input_bytes as i32)
            .bind(self.text.max_output_tokens as i32)
            .bind(self.text.stream)
    }
}

impl Store {
    pub fn new(
        db: Arc<WorkerDatabase>,
        origin: String,
        sealing: hmac::Key,
        limits: Option<CaptureLimits>,
        capacity: &Capacity,
        adaptive_output_tokens: Option<usize>,
    ) -> Self {
        let writes = capacity.optional_writes();
        let diagnostics = DiagnosticSink::start(db.clone(), writes.clone());
        let capture = limits.map(|limits| Capture::start(&db.pool, origin.clone(), limits, writes));
        Self {
            db,
            proxies: Arc::default(),
            origin,
            sealing,
            diagnostics,
            dispatch_queue: Arc::new(DispatchQueue::new(capacity.queue_budget())),
            metrics: Arc::default(),
            sizing: adaptive_output_tokens.map(super::sizing::Forecast::new),
            capture,
        }
    }

    pub fn milestone(&self, request: Uuid, attempt: Uuid, milestone: Milestone) {
        if let Some(capture) = &self.capture {
            capture.record(request, attempt, milestone);
        }
    }

    async fn checkout(
        &self,
        wait: &super::routing::Histogram,
    ) -> Result<PoolConnection<Postgres>, sqlx::Error> {
        let _timer = wait.start();
        self.db.pool.acquire().await
    }

    async fn reservation_connection(&self) -> Result<PoolConnection<Postgres>, sqlx::Error> {
        self.checkout(&self.metrics.reservation_checkout).await
    }

    pub async fn candidates(
        &self,
        rid: Uuid,
        aid: Uuid,
        kid: Uuid,
        seal: &[u8],
        streaming: bool,
        affinity: Option<cache_affinity::Key>,
    ) -> Result<(Candidates, Option<AsyncInstant>), &'static str> {
        // Use the time before the query, so a slow DB roundtrip cannot extend the hold.
        let queried = AsyncInstant::now();
        let checkout = self.metrics.quote_checkout.start();
        let slot = self.db.slot().await;
        let mut connection = self
            .db
            .pool
            .acquire()
            .await
            .map_err(|_| "qualification database unavailable")?;
        drop(checkout);
        let row = sqlx::query(
            "SELECT relay_hosted.request_text_candidates($1,$2,$3,$4,$5,$7::bytea),
                    CASE WHEN $6 THEN relay_hosted.text_stream_window($2,$3,$4,$5) END",
        )
        .bind(&self.origin)
        .bind(rid)
        .bind(aid)
        .bind(kid)
        .bind(seal)
        .bind(streaming)
        .bind(affinity.as_ref().map(|key| key.as_slice()))
        .fetch_one(&mut *connection)
        .await
        .map_err(|_| "qualification database unavailable")?;
        drop(connection);
        drop(slot);
        // Keep decoding inside the quote measurement but distinguish it from
        // time spent waiting for the pool, query and transfer. No JSON tree.
        let (quote, window_ms): (Option<Json<Candidates>>, Option<i64>) = {
            let _timer = self.metrics.quote_decode.start();
            sqlx::FromRow::from_row(&row).map_err(|_| "invalid supplier projection")?
        };
        let Json(candidates) = quote.ok_or("reservation no longer dispatchable")?;
        let deadline = window_ms
            .and_then(|ms| u64::try_from(ms).ok())
            // Leave time to record the terminal. PostgreSQL still enforces its own cutoff.
            .map(|ms| queried + Duration::from_millis(ms.saturating_sub(2_000)));
        Ok((candidates, deadline))
    }

    pub async fn reserve_text(
        &self,
        request: &TextReservation<'_>,
        parent: Option<Uuid>,
        websocket_features: Option<i16>,
    ) -> Result<ReservationOutcome, sqlx::Error> {
        let query = sqlx::query_as(
            "SELECT *, NULL::text AS upstream_name FROM relay_hosted.reserve_published_text($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14)",
        );
        request
            .bind(&self.origin, query)
            .bind(request.text.wire.as_str())
            .bind(parent)
            .bind(request.text.cache_policy)
            .bind(websocket_features)
            .fetch_one(&mut *self.reservation_connection().await?)
            .await
            .map(ReservationRow::decode)
    }

    pub async fn text_repeat(
        &self,
        key: Uuid,
        proof: &[u8],
        op: &[u8],
        stable: &[u8],
        streaming: bool,
    ) -> Result<Option<Repeat>, sqlx::Error> {
        let _slot = self.db.slot().await;
        let row: Option<(String, Option<Uuid>)> = sqlx::query_as(
            "SELECT result, rid FROM relay_hosted.key_text_repeat($1,$2,$3,$4,$5,$6)",
        )
        .bind(&self.origin)
        .bind(key)
        .bind(proof)
        .bind(op)
        .bind(stable)
        .bind(streaming)
        .fetch_optional(&self.db.pool)
        .await?;
        Ok(row.map(|(result, id)| Repeat::decode(&result, id)))
    }

    pub async fn reserve_gemini(
        &self,
        request: &TextReservation<'_>,
        cache: Option<Uuid>,
        resume: Option<[u8; 32]>,
    ) -> Result<ReservationOutcome, sqlx::Error> {
        let query = match resume {
            Some(_) => {
                "SELECT * FROM relay_hosted.reserve_gemini_continuation($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)"
            }
            None => {
                "SELECT * FROM relay_hosted.reserve_cached_gemini($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)"
            }
        };
        let query = request.bind(&self.origin, sqlx::query_as(query));
        let query = if let Some(fingerprint) = &resume {
            query.bind(fingerprint.as_slice())
        } else {
            query
        };
        query
            .bind(cache)
            .fetch_one(&mut *self.reservation_connection().await?)
            .await
            .map(ReservationRow::decode)
    }

    pub async fn reserve_message_thread(
        &self,
        request: &TextReservation<'_>,
        previous: Option<hmac::Tag>,
    ) -> Result<ReservationOutcome, sqlx::Error> {
        let query = sqlx::query_as(
            "SELECT *, NULL::text AS upstream_name FROM relay_hosted.reserve_message_thread($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)",
        );
        request
            .bind(&self.origin, query)
            .bind(request.text.cache_policy)
            .bind(previous.as_ref().map(AsRef::as_ref))
            .fetch_one(&mut *self.reservation_connection().await?)
            .await
            .map(ReservationRow::decode)
    }

    pub async fn reject_message_thread(
        &self,
        ids: RequestIds,
        seal: hmac::Tag,
        code: &str,
    ) -> bool {
        let captured: Result<bool, _> =
            sqlx::query_scalar("SELECT relay_hosted.reject_message_thread($1,$2,$3,$4,$5)")
                .bind(ids.offer)
                .bind(ids.request)
                .bind(ids.attempt)
                .bind(seal.as_ref())
                .bind(code)
                .fetch_one(&self.db.pool)
                .await;
        matches!(captured, Ok(true))
            && matches!(
                self.reconcile(ids, ReconcileAction::Deadline).await,
                Ok(Reconciliation::Settled | Reconciliation::Released)
            )
    }

    async fn capture(
        &self,
        ids: RequestIds,
        kind: HostedTerminalKind,
        usage: HostedUsage,
        started: Instant,
        generation: Option<HostedGeneration>,
        terminal: &TerminalBinding,
    ) -> Result<Option<PoolConnection<Postgres>>, sqlx::Error> {
        let counts = usage.billable();
        let elapsed_ms = if kind == HostedTerminalKind::Completed {
            i32::try_from(started.elapsed().as_millis()).ok()
        } else {
            None
        };
        let first_token_ms = generation.and_then(|v| {
            i32::try_from(
                v.first_token_at
                    .checked_duration_since(started)?
                    .as_millis(),
            )
            .ok()
        });
        let q = sqlx::query_scalar(match terminal {
            TerminalBinding::MessageThread(_) =>
                "SELECT relay_hosted.capture_message_thread_terminal($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
            TerminalBinding::Gemini { .. } =>
                "SELECT relay_hosted.capture_gemini_continuation_terminal($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",
            _ => "SELECT relay_hosted.capture_text_terminal($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)",
        })
        .bind(ids.offer)
        .bind(ids.request)
        .bind(ids.attempt)
        .bind(kind.as_str())
        .bind(counts[0])
        .bind(counts[1])
        .bind(counts[2])
        .bind(elapsed_ms);
        let cache = usage.cache_write_observation();
        let q = match terminal {
            TerminalBinding::MessageThread(tag) => q.bind(cache).bind(tag.as_ref()),
            TerminalBinding::Gemini {
                fingerprint,
                exhausted,
            } => q.bind(cache).bind(fingerprint.as_slice()).bind(exhausted),
            _ => q
                .bind(generation.map(|v| v.duration_ms))
                .bind(generation.map(|v| v.output_tokens))
                .bind(cache)
                .bind(first_token_ms),
        };
        let mut conn = self.checkout(&self.metrics.terminal_checkout).await?;
        let accepted: bool = q.fetch_one(&mut *conn).await?;
        Ok(accepted.then_some(conn))
    }

    pub fn sample(
        &self,
        workspace: Uuid,
        key: &Key,
        text: &HostedTextRequest,
    ) -> Option<super::sizing::Sample> {
        self.sizing.as_ref()?;
        super::sizing::Sample::new(workspace, key, text)
    }

    pub async fn apply_terminal(
        &self,
        ids: RequestIds,
        started: Instant,
        generation: Option<HostedGeneration>,
        result: Terminal,
    ) -> Reconciliation {
        let Terminal {
            kind,
            usage,
            binding: terminal,
            sample,
        } = result;
        let (rid, aid) = (ids.request, ids.attempt);
        self.milestone(rid, aid, Milestone::TerminalObserved);
        // Mandatory recovery evidence commits before accounting, independently of optional diagnostics.
        let captured = {
            let _timer = self.metrics.terminal_capture.start();
            self.capture(ids, kind, usage, started, generation, &terminal)
                .await
        };
        let Ok(Some(mut conn)) = captured else {
            self.diagnostics
                .record(ids, Observation::EvidenceUnavailable);
            return Reconciliation::Unconfirmed;
        };
        self.milestone(rid, aid, Milestone::EvidenceCommitted);
        // Keep two autocommit statements: a failed settlement must not undo
        // the evidence. Don't queue for a second checkout while a slot is held.
        let reconciled = {
            let _timer = self.metrics.terminal_reconcile.start();
            self.reconcile_connected(&mut conn, ids, ReconcileAction::Deadline)
                .await
        };
        match reconciled {
            Ok(Reconciliation::Settled) => {
                self.milestone(rid, aid, Milestone::AccountingSettled);
                if kind == HostedTerminalKind::Completed {
                    if let (Some(forecast), Some(sample)) = (&self.sizing, sample) {
                        forecast.record(sample, usage);
                    }
                    self.metrics.completed(usage.measured_cache());
                    // Settlement has committed. Reuse its connection even on
                    // a one-connection installation; never queue another checkout.
                    match terminal {
                        TerminalBinding::Conversion(commit) => commit.commit(),
                        TerminalBinding::CacheHint(hint)
                            if !hint.remember(&mut conn, rid, aid).await =>
                        {
                            self.metrics.hint_skipped();
                        }
                        _ => (),
                    }
                }
                Reconciliation::Settled
            }
            Ok(Reconciliation::Pending) => {
                self.milestone(rid, aid, Milestone::AccountingPending);
                Reconciliation::Pending
            }
            _ => {
                self.diagnostics
                    .record(ids, Observation::SettlementDeferred);
                Reconciliation::Unconfirmed
            }
        }
    }

    pub async fn stream_usage(
        &self,
        ids: RequestIds,
        usage: HostedUsage,
    ) -> Result<(), sqlx::Error> {
        let counts = usage.billable();
        sqlx::query("SELECT relay_hosted.capture_text_stream_usage($1,$2,$3,$4,$5,$6,$7)")
            .bind(ids.offer)
            .bind(ids.request)
            .bind(ids.attempt)
            .bind(counts[0])
            .bind(counts[1])
            .bind(counts[2])
            .bind(usage.cache_write_observation())
            .execute(&self.db.pool)
            .await?;
        Ok(())
    }

    pub async fn reconcile(
        &self,
        ids: RequestIds,
        action: ReconcileAction,
    ) -> Result<Reconciliation, sqlx::Error> {
        let mut conn = self.db.pool.acquire().await?;
        self.reconcile_connected(&mut conn, ids, action).await
    }

    async fn reconcile_connected(
        &self,
        conn: &mut PgConnection,
        ids: RequestIds,
        action: ReconcileAction,
    ) -> Result<Reconciliation, sqlx::Error> {
        let (result, backend): (String, i32) = sqlx::query_as(
            "SELECT relay_hosted.reconcile_text_attempt($1,$2,$3,$4),pg_backend_pid()",
        )
        .bind(ids.offer)
        .bind(ids.request)
        .bind(ids.attempt)
        .bind(action.as_str())
        .fetch_one(conn)
        .await?;
        let result = match result.as_str() {
            "settled" => Reconciliation::Settled,
            "released" => Reconciliation::Released,
            "pending" => Reconciliation::Pending,
            _ => Reconciliation::Unconfirmed,
        };
        if matches!(result, Reconciliation::Settled | Reconciliation::Released) {
            self.dispatch_queue.reconciled(backend as u32);
        }
        Ok(result)
    }

    pub async fn record_route_error(&self, ids: RequestIds, error: HostedExecutionError) {
        let query = if let Some(delay) = error.retry_ms() {
            sqlx::query("SELECT relay_hosted.record_text_cooldown($1,$2,$3,$4)")
                .bind(ids.offer)
                .bind(ids.request)
                .bind(ids.attempt)
                .bind(i64::try_from(delay).unwrap_or(i64::MAX))
        } else if let Some(status) = super::routing::transient_status(error) {
            sqlx::query("SELECT relay_hosted.record_supplier_failure($1,$2,$3,$4)")
                .bind(ids.offer)
                .bind(ids.request)
                .bind(ids.attempt)
                .bind(i32::from(status))
        } else {
            return;
        };
        // Feedback cannot decide execution certainty or prevent reconciliation.
        if !matches!(
            tokio::time::timeout(Duration::from_secs(1), query.execute(&self.db.pool)).await,
            Ok(Ok(_))
        ) {
            static NOTICE: std::sync::LazyLock<super::diagnostics::DropNotice> =
                std::sync::LazyLock::new(|| {
                    super::diagnostics::DropNotice::new("supplier recovery observation unavailable")
                });
            NOTICE.emit();
        }
    }
}

impl HostedDispatchAuthority for Claim<'_> {
    fn observes_sends(&self) -> bool {
        self.observation.is_some()
    }

    fn observe_send(&self, send: zenith_relay_core::gateway::hosted::HostedSendObservation) {
        if let Some(turn) = self.observation {
            turn.sent(send);
        }
    }

    fn claim<'a>(
        &'a self,
        a: &'a HostedAttempt,
    ) -> Pin<Box<dyn Future<Output = Result<(), ClaimError>> + Send + 'a>> {
        Box::pin(async move {
            let store = self.store;
            let _timer = store.metrics.claim.start();
            let id = |s: &str| Uuid::parse_str(s).map_err(|_| ClaimError::Denied);
            let rid = id(&a.request_id)?;
            let aid = id(&a.attempt_id)?;
            if a.provider_revision != self.route.supplier.authorization_revision() {
                return Err(ClaimError::Denied);
            }
            let seal = a.body_binding.commitment(&store.sealing);
            // A fenced installation or unexpected migration history yields
            // no row: PostgreSQL must not invoke the claim in that case.
            let sql = if self.proxy.is_some() {
                crate::db::current_installation_query!(closed "relay_hosted.claim_proxied_text_candidate($1,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21::text::inet,true)")
            } else {
                crate::db::current_installation_query!(closed "relay_hosted.claim_text_candidate($1,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17)")
            };
            let mut query = crate::db::installation_scalar(&store.origin, sql)
                .bind(rid)
                .bind(aid)
                .bind(id(&a.workspace_id)?)
                .bind(id(&a.key_id)?)
                .bind(id(&a.source_id)?)
                .bind(&a.model_id)
                .bind(i64::try_from(a.authority_revision).map_err(|_| ClaimError::Denied)?)
                .bind(i64::try_from(a.tariff_revision).map_err(|_| ClaimError::Denied)?)
                .bind(a.bound_micro_usd)
                .bind(seal.as_ref())
                .bind(a.max_input_bytes as i32)
                .bind(a.max_output_tokens as i32)
                .bind(self.route.item)
                .bind(self.route.rate_revision);
            if let Some(proxy) = self.proxy {
                let (shared, path) = proxy.limits();
                query = query
                    .bind(proxy.tag.as_slice())
                    .bind(i32::from(shared))
                    .bind(i32::from(path))
                    .bind(proxy.pin.map(|ip| ip.to_string()));
            }
            let result: String = {
                let mut connection = store
                    .checkout(&store.metrics.claim_checkout)
                    .await
                    .map_err(|_| ClaimError::Unconfirmed)?;
                query
                    .fetch_one(&mut *connection)
                    .await
                    .map_err(|_| ClaimError::Unconfirmed)?
            };
            let outcome = if let Some(proxy) = self.proxy
                && let Some(count) = result.strip_prefix("claimed:")
                && let Ok(occupied @ 1..=128) = count.parse::<u16>()
            {
                proxy.claimed(occupied);
                "claimed"
            } else {
                result.as_str()
            };
            match outcome {
                "claimed" => {
                    if let Some(received) = self.http_received {
                        store
                            .metrics
                            .http_admitted(received.elapsed(), self.turn.waited);
                    }
                    store.metrics.dispatched(self.turn, self.retained);
                    self.turn.claimed();
                    store.milestone(rid, aid, Milestone::DispatchCommitted);
                    self.slot.claimed();
                    Ok(())
                }
                "proxy_busy" if self.proxy.is_some() => {
                    store.metrics.proxy_busy();
                    Err(ClaimError::Busy)
                }
                "busy" => Err(ClaimError::Busy),
                "denied" => Err(ClaimError::Denied),
                _ => Err(ClaimError::Unconfirmed),
            }
        })
    }
}

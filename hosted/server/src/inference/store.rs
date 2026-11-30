use super::{
    HostedTextRequest, Key,
    cache_affinity::{Affinity, Hint},
    capture::{Capture, Milestone},
    diagnostics::{DiagnosticSink, Observation, RequestIds},
    dispatch_queue::{DispatchQueue, Turn},
};
use crate::config::CaptureLimits;
use ring::hmac;
use serde::Deserialize;
use serde_json::Value;
use sqlx::{PgPool, Postgres, postgres::PgArguments, query::QueryAs};
use std::{
    future::Future,
    net::Ipv4Addr,
    pin::Pin,
    time::{Duration, Instant},
};
use tokio::time::Instant as AsyncInstant;
use uuid::Uuid;
use zenith_relay_core::{
    gateway::hosted::{
        ClaimError, HostedAttempt, HostedDispatchAuthority, HostedGeminiContinuation,
        HostedGeminiToken, HostedGeneration, HostedUsage,
    },
    scheduler::rotation::RotationMode,
};

#[derive(Deserialize)]
pub(super) struct Route {
    pub item: Uuid,
    pub source: Uuid,
    pub model: String,
    pub endpoint: String,
    pub direct_ipv4: Option<Ipv4Addr>,
    pub proxy_revision: i64,
    pub uses_proxy: bool,
    pub provider_revision: i64,
    pub input_bytes: usize,
    pub rate_revision: i64,
    pub cost: u64,
    pub busy: bool,
    pub priority: i32,
}

#[derive(Deserialize)]
pub(super) struct Candidates {
    pub scope: Uuid,
    pub mode: RotationMode,
    pub workspace_busy: bool,
    pub items: Vec<Route>,
}

pub(super) struct Claim<'a> {
    pub store: &'a Store,
    pub route: &'a Route,
    pub turn: &'a Turn<'a>,
}

pub(super) enum TerminalBinding {
    Plain,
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
    ) -> Self {
        if let Some((context, token)) = gemini {
            Self::Gemini {
                fingerprint: context.bind(token),
                exhausted: token.exhausted,
            }
        } else if let Some(tag) = thread {
            Self::MessageThread(tag)
        } else if let Some(hint) = affinity {
            Self::CacheHint(hint)
        } else {
            Self::Plain
        }
    }
}

pub(super) struct Store {
    pub pool: PgPool,
    pub origin: String,
    pub sealing: hmac::Key,
    pub diagnostics: DiagnosticSink,
    pub dispatch_queue: DispatchQueue,
    pub cache_affinity: Affinity,
    capture: Option<Capture>,
}

pub(super) type Reserved = (
    String,
    Option<Uuid>,
    Option<Uuid>,
    Option<Uuid>,
    Option<i64>,
    Option<i64>,
    Option<Uuid>,
    Option<i64>,
);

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
        pool: PgPool,
        origin: String,
        sealing: hmac::Key,
        limits: Option<CaptureLimits>,
    ) -> Self {
        let diagnostics = DiagnosticSink::start(pool.clone());
        let capture = limits.map(|limits| Capture::start(&pool, origin.clone(), limits));
        Self {
            pool,
            origin,
            sealing,
            diagnostics,
            dispatch_queue: DispatchQueue::default(),
            cache_affinity: Affinity::default(),
            capture,
        }
    }

    pub fn milestone(&self, request: Uuid, attempt: Uuid, milestone: Milestone) {
        if let Some(capture) = &self.capture {
            capture.record(request, attempt, milestone);
        }
    }

    pub async fn candidates(
        &self,
        rid: Uuid,
        aid: Uuid,
        kid: Uuid,
        seal: &[u8],
        streaming: bool,
    ) -> Result<(Candidates, Option<AsyncInstant>), &'static str> {
        // Use the time before the query, so a slow DB roundtrip cannot extend the hold.
        let queried = AsyncInstant::now();
        let (v, window_ms): (Option<Value>, Option<i64>) = sqlx::query_as(
            "SELECT relay_hosted.request_text_candidates($1,$2,$3,$4,$5),
                    CASE WHEN $6 THEN relay_hosted.text_stream_window($2,$3,$4,$5) END",
        )
        .bind(&self.origin)
        .bind(rid)
        .bind(aid)
        .bind(kid)
        .bind(seal)
        .bind(streaming)
        .fetch_one(&self.pool)
        .await
        .map_err(|_| "qualification database unavailable")?;
        let candidates = serde_json::from_value(v.ok_or("reservation no longer dispatchable")?)
            .map_err(|_| "invalid supplier projection")?;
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
    ) -> Result<Reserved, sqlx::Error> {
        let query = sqlx::query_as(
            "SELECT * FROM relay_hosted.reserve_published_text($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14)",
        );
        request
            .bind(&self.origin, query)
            .bind(request.text.wire.as_str())
            .bind(parent)
            .bind(request.text.cache_policy)
            .bind(websocket_features)
            .fetch_one(&self.pool)
            .await
    }

    pub async fn text_repeat(
        &self,
        key: Uuid,
        proof: &[u8],
        op: &[u8],
        stable: &[u8],
        streaming: bool,
    ) -> Result<Option<(String, Option<Uuid>)>, sqlx::Error> {
        sqlx::query_as("SELECT * FROM relay_hosted.key_text_repeat($1,$2,$3,$4,$5,$6)")
            .bind(&self.origin)
            .bind(key)
            .bind(proof)
            .bind(op)
            .bind(stable)
            .bind(streaming)
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn reserve_gemini(
        &self,
        request: &TextReservation<'_>,
        cache: Option<Uuid>,
        resume: Option<[u8; 32]>,
    ) -> Result<(Reserved, Option<String>), sqlx::Error> {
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
        let (result, rid, attempt, space, epoch, held, offer, tariff, name) =
            query.bind(cache).fetch_one(&self.pool).await?;
        Ok((
            (result, rid, attempt, space, epoch, held, offer, tariff),
            name,
        ))
    }

    pub async fn reserve_message_thread(
        &self,
        request: &TextReservation<'_>,
        previous: Option<hmac::Tag>,
    ) -> Result<Reserved, sqlx::Error> {
        let query = sqlx::query_as(
            "SELECT * FROM relay_hosted.reserve_message_thread($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)",
        );
        request
            .bind(&self.origin, query)
            .bind(request.text.cache_policy)
            .bind(previous.as_ref().map(AsRef::as_ref))
            .fetch_one(&self.pool)
            .await
    }

    pub async fn reject_message_thread(
        &self,
        (offer, rid, aid): RequestIds,
        seal: hmac::Tag,
        code: &str,
    ) -> bool {
        let captured: Result<bool, _> =
            sqlx::query_scalar("SELECT relay_hosted.reject_message_thread($1,$2,$3,$4,$5)")
                .bind(offer)
                .bind(rid)
                .bind(aid)
                .bind(seal.as_ref())
                .bind(code)
                .fetch_one(&self.pool)
                .await;
        matches!(captured, Ok(true))
            && matches!(
                self.reconcile(offer, rid, aid, "deadline").await.as_deref(),
                Ok("settled" | "released")
            )
    }

    async fn capture(
        &self,
        (offer, rid, aid): RequestIds,
        state: &str,
        usage: HostedUsage,
        started: Instant,
        generation: Option<HostedGeneration>,
        terminal: &TerminalBinding,
    ) -> Result<bool, sqlx::Error> {
        let counts = usage.billable();
        let elapsed_ms = if state == "completed" {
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
        .bind(offer)
        .bind(rid)
        .bind(aid)
        .bind(state)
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
        q.fetch_one(&self.pool).await
    }

    pub async fn apply_terminal(
        &self,
        ids: RequestIds,
        state: &str,
        usage: HostedUsage,
        started: Instant,
        generation: Option<HostedGeneration>,
        terminal: TerminalBinding,
    ) -> bool {
        let (offer, rid, aid) = ids;
        let observed = AsyncInstant::now();
        self.milestone(rid, aid, Milestone::TerminalObserved);
        // Mandatory recovery evidence commits before accounting, independently of optional diagnostics.
        if !matches!(
            self.capture(ids, state, usage, started, generation, &terminal)
                .await,
            Ok(true)
        ) {
            self.diagnostics
                .record(ids, Observation::EvidenceUnavailable);
            return false;
        }
        self.milestone(rid, aid, Milestone::EvidenceCommitted);
        match self.reconcile(offer, rid, aid, "deadline").await.as_deref() {
            Ok("settled") => {
                self.milestone(rid, aid, Milestone::AccountingSettled);
                if state == "completed"
                    && let TerminalBinding::CacheHint(hint) = terminal
                {
                    self.cache_affinity.completed(hint, observed);
                }
            }
            Ok("pending") => self.milestone(rid, aid, Milestone::AccountingPending),
            _ => {
                self.diagnostics
                    .record(ids, Observation::SettlementDeferred);
                return false;
            }
        }
        true
    }

    pub async fn stream_usage(
        &self,
        offer: Uuid,
        rid: Uuid,
        aid: Uuid,
        usage: HostedUsage,
    ) -> Result<(), sqlx::Error> {
        let counts = usage.billable();
        sqlx::query("SELECT relay_hosted.capture_text_stream_usage($1,$2,$3,$4,$5,$6,$7)")
            .bind(offer)
            .bind(rid)
            .bind(aid)
            .bind(counts[0])
            .bind(counts[1])
            .bind(counts[2])
            .bind(usage.cache_write_observation())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn reconcile(
        &self,
        offer: Uuid,
        rid: Uuid,
        aid: Uuid,
        action: &str,
    ) -> Result<String, sqlx::Error> {
        let result = reconcile(&self.pool, offer, rid, aid, action).await;
        if matches!(result.as_deref(), Ok("settled" | "released")) {
            self.dispatch_queue.capacity_changed();
        }
        result
    }

    pub async fn cooldown(
        &self,
        offer: Uuid,
        rid: Uuid,
        aid: Uuid,
        delay_ms: u64,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("SELECT relay_hosted.record_text_cooldown($1,$2,$3,$4)")
            .bind(offer)
            .bind(rid)
            .bind(aid)
            .bind(i64::try_from(delay_ms).unwrap_or(i64::MAX))
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

impl HostedDispatchAuthority for Claim<'_> {
    fn claim<'a>(
        &'a self,
        a: &'a HostedAttempt,
    ) -> Pin<Box<dyn Future<Output = Result<(), ClaimError>> + Send + 'a>> {
        Box::pin(async move {
            let store = self.store;
            crate::db::closed_setup(&store.pool, &store.origin)
                .await
                .map_err(|_| ClaimError::Unconfirmed)?;
            let id = |s: &str| Uuid::parse_str(s).map_err(|_| ClaimError::Denied);
            let rid = id(&a.request_id)?;
            let aid = id(&a.attempt_id)?;
            let seal = a.body_binding.commitment(&store.sealing);
            let result: String = sqlx::query_scalar(
                "SELECT relay_hosted.claim_text_candidate($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15)",
            )
            .bind(&store.origin)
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
            .bind(self.route.rate_revision)
            .fetch_one(&store.pool)
            .await
            .map_err(|_| ClaimError::Unconfirmed)?;
            match result.as_str() {
                "claimed" => {
                    self.turn.claimed();
                    store.milestone(rid, aid, Milestone::DispatchCommitted);
                    Ok(())
                }
                "busy" => Err(ClaimError::Busy),
                "denied" => Err(ClaimError::Denied),
                _ => Err(ClaimError::Unconfirmed),
            }
        })
    }
}

async fn reconcile(
    pool: &PgPool,
    offer: Uuid,
    rid: Uuid,
    aid: Uuid,
    action: &str,
) -> Result<String, sqlx::Error> {
    sqlx::query_scalar("SELECT relay_hosted.reconcile_text_attempt($1,$2,$3,$4)")
        .bind(offer)
        .bind(rid)
        .bind(aid)
        .bind(action)
        .fetch_one(pool)
        .await
}

/// One bounded pass, independent of current service mode, originator, or published offer.
pub async fn reconcile_due(pool: &PgPool) -> Result<usize, sqlx::Error> {
    let due: Vec<(Uuid, Uuid, Uuid)> = sqlx::query_as("SELECT * FROM relay_hosted.due_text()")
        .fetch_all(pool)
        .await?;
    let mut first_error = None;
    for (oid, rid, aid) in &due {
        if let Err(error) = reconcile(pool, *oid, *rid, *aid, "deadline").await {
            first_error.get_or_insert(error);
        }
    }
    for purge in [
        "SELECT relay_hosted.purge_gemini_cached_contents()",
        "SELECT relay_hosted.purge_gemini_continuations()",
        "SELECT relay_hosted.purge_message_threads()",
    ] {
        if let Err(error) = sqlx::query(purge).execute(pool).await {
            first_error.get_or_insert(error);
        }
    }
    first_error.map_or(Ok(due.len()), Err)
}

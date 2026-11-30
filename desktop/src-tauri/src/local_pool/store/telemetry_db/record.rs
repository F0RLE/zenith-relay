use super::usage::{CANDIDATE_USAGE_KEYS_SQL, UsageTotalsSample, combine_totals, rust_u64};
use super::{
    ErrorCode, LocalPoolError, Result, TelemetryDb, UsageEvent, UsageTotals, db_error, lock_error,
    sql_u64,
};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};
use std::sync::{LazyLock, atomic::Ordering};

mod aggregate;
pub(super) use aggregate::{
    CANDIDATE_ROLLUP_TOKEN_OFFSET, UsageAggregate, apply_aggregate_delta,
    candidate_rollup_select_sql, candidate_rollup_upsert_sql,
};
#[cfg(test)]
mod tests;

enum UsageRecordKind {
    FinalRequest,
    AttemptHistory,
}

impl UsageRecordKind {
    fn table_name(&self) -> &'static str {
        match self {
            Self::FinalRequest => "request_logs",
            Self::AttemptHistory => "request_attempts",
        }
    }

    fn upsert_sql(&self) -> &'static str {
        static REQUEST: LazyLock<String> =
            LazyLock::new(|| UsageRecordKind::FinalRequest.build_upsert_sql());
        static ATTEMPT: LazyLock<String> =
            LazyLock::new(|| UsageRecordKind::AttemptHistory.build_upsert_sql());
        match self {
            Self::FinalRequest => &REQUEST,
            Self::AttemptHistory => &ATTEMPT,
        }
    }

    fn previous_sql(&self) -> &'static str {
        static REQUEST: LazyLock<String> =
            LazyLock::new(|| UsageRecordKind::FinalRequest.build_previous_sql());
        static ATTEMPT: LazyLock<String> =
            LazyLock::new(|| UsageRecordKind::AttemptHistory.build_previous_sql());
        match self {
            Self::FinalRequest => &REQUEST,
            Self::AttemptHistory => &ATTEMPT,
        }
    }

    fn build_previous_sql(&self) -> String {
        let table_name = self.table_name();
        let attempt_filter = match self {
            Self::FinalRequest => "",
            Self::AttemptHistory => " AND attempt = ?2",
        };
        format!(
            "SELECT attempt, usage_aggregate_recorded, {CANDIDATE_USAGE_KEYS_SQL},
                input_tokens, cached_input_tokens, cache_write_input_tokens, cache_write_ttl,
                output_tokens, total_tokens, applied_service_tier, success, latency_ms, ttft_ms,
                generation_ms, reasoning_tokens, image_usage_json
             FROM {table_name} WHERE request_id = ?1{attempt_filter}"
        )
    }

    fn build_upsert_sql(&self) -> String {
        let table_name = self.table_name();
        let conflict_columns = match self {
            Self::FinalRequest => "request_id",
            Self::AttemptHistory => "request_id, attempt",
        };
        format!(
            "INSERT INTO {table_name} (
                request_id, attempt, local_key_id, source_id, candidate_id, account_id,
                requested_model, resolved_model, wire_api, transport, success, http_status,
                error_category, latency_ms, ttft_ms, generation_ms, input_tokens, cached_input_tokens,
                cache_write_input_tokens, reasoning_tokens, output_tokens, total_tokens,
                service_tier, applied_service_tier, routing_json, tool_use_json, error_origin,
                requested_reasoning_effort, effective_reasoning_effort, cache_write_ttl,
                usage_aggregate_recorded, client_context_id, upstream_error_json, image_usage_json,
                routing_diagnostics_id, tool_diagnostics_id, is_image_usage
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30, 1, ?31, ?32, ?33, ?34, ?35, ?33 IS NOT NULL)
            ON CONFLICT({conflict_columns}) DO UPDATE SET
                created_at = CURRENT_TIMESTAMP,
                attempt = excluded.attempt,
                local_key_id = excluded.local_key_id,
                source_id = excluded.source_id,
                candidate_id = excluded.candidate_id,
                account_id = excluded.account_id,
                requested_model = excluded.requested_model,
                resolved_model = excluded.resolved_model,
                wire_api = excluded.wire_api,
                transport = excluded.transport,
                success = excluded.success,
                http_status = excluded.http_status,
                error_category = excluded.error_category,
                latency_ms = excluded.latency_ms,
                ttft_ms = excluded.ttft_ms,
                generation_ms = excluded.generation_ms,
                input_tokens = excluded.input_tokens,
                cached_input_tokens = excluded.cached_input_tokens,
                cache_write_input_tokens = excluded.cache_write_input_tokens,
                reasoning_tokens = excluded.reasoning_tokens,
                output_tokens = excluded.output_tokens,
                total_tokens = excluded.total_tokens,
                service_tier = excluded.service_tier,
                applied_service_tier = excluded.applied_service_tier,
                routing_json = excluded.routing_json,
                tool_use_json = excluded.tool_use_json,
                routing_diagnostics_id = excluded.routing_diagnostics_id,
                tool_diagnostics_id = excluded.tool_diagnostics_id,
                diagnostics_pruned = 0,
                error_origin = excluded.error_origin,
                requested_reasoning_effort = excluded.requested_reasoning_effort,
                effective_reasoning_effort = excluded.effective_reasoning_effort,
                cache_write_ttl = excluded.cache_write_ttl,
                client_context_id = excluded.client_context_id,
                upstream_error_json = excluded.upstream_error_json,
                image_usage_json = excluded.image_usage_json,
                is_image_usage = excluded.is_image_usage,
                usage_aggregate_recorded = 1
            WHERE excluded.attempt >= {table_name}.attempt
              AND (excluded.attempt > {table_name}.attempt
                OR COALESCE(json_extract(COALESCE({table_name}.routing_json,
                    (SELECT data_json FROM usage_diagnostics WHERE id = {table_name}.routing_diagnostics_id)), '$.requestTiming.projectionOnly'), 0) = 0
                OR COALESCE(json_extract((SELECT data_json FROM usage_diagnostics
                    WHERE id = excluded.routing_diagnostics_id), '$.requestTiming.projectionOnly'), 0) = 1)"
        )
    }
}

impl TelemetryDb {
    pub fn record(&self, event: &UsageEvent) -> Result<()> {
        if event.attempt == 0 && !is_local_pre_dispatch_rejection(event) {
            return Err(LocalPoolError::new(
                ErrorCode::InvalidState,
                "usage attempt must be at least one",
            ));
        }
        let routing_json = event
            .routing
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|error| {
                LocalPoolError::new(
                    ErrorCode::Io,
                    format!("usage routing diagnostics serialization failed: {error}"),
                )
            })?;
        let tool_use_json = event
            .tool_use
            .has_evidence()
            .then(|| serde_json::to_string(&event.tool_use))
            .transpose()
            .map_err(|error| {
                LocalPoolError::new(
                    ErrorCode::Io,
                    format!("usage tool diagnostics serialization failed: {error}"),
                )
            })?;
        let upstream_error_json = event
            .upstream_error
            .as_ref()
            .filter(|_| !event.success)
            .map(|details| serde_json::to_string(&details.sanitized()))
            .transpose()
            .map_err(|_| {
                LocalPoolError::new(
                    ErrorCode::Io,
                    "upstream error diagnostics serialization failed",
                )
            })?;
        let requested_reasoning_effort = event
            .requested_reasoning_effort
            .as_deref()
            .and_then(zenith_relay_core::normalize_reasoning_effort);
        let image_usage_json = event
            .image_usage
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|_| LocalPoolError::new(ErrorCode::Io, "image usage serialization failed"))?;
        let effective_reasoning_effort = event
            .effective_reasoning_effort
            .as_deref()
            .and_then(zenith_relay_core::normalize_reasoning_effort);
        let cache_write_ttl = event
            .cache_write_ttl
            .as_deref()
            .and_then(zenith_relay_core::usage::normalize_reported_cache_ttls);
        let mut connection = self.lock_connection()?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_error)?;
        let previous_usage = previous_usage_log(&transaction, &event.request_id, None)?;
        let projection_only = event.is_request_completion();
        // Attempt zero describes a locally rejected client request, not a
        // provider send. Keep its final outcome without inventing consumption.
        let record_send = event.attempt > 0 && !projection_only;
        // A completion can only close an existing request. It is not a new send
        // and cannot recreate telemetry that the user cleared in the meantime.
        if projection_only && previous_usage.is_none() {
            return Ok(());
        }
        let request_timing = event
            .routing
            .as_ref()
            .and_then(|routing| routing.request_timing.as_ref());
        let send = UsageTotalsSample::from(event);
        let request = UsageTotalsSample {
            latency_ms: request_timing.map_or(send.latency_ms, |timing| timing.duration_ms),
            ttft_ms: request_timing.map_or(send.ttft_ms, |timing| timing.ttft_ms),
            ..send
        };
        let stored_attempt = if record_send {
            previous_usage_log(&transaction, &event.request_id, Some(event.attempt))?
        } else {
            None
        };
        let previous_attempt = stored_attempt.as_ref().or_else(|| {
            previous_usage
                .as_ref()
                .filter(|old| record_send && old.attempt == i64::from(event.attempt))
        });
        let is_latest_attempt = previous_usage
            .as_ref()
            .is_none_or(|previous_usage| i64::from(event.attempt) >= previous_usage.attempt);
        let routing_id = super::diagnostics::store_json(&transaction, routing_json.as_deref())?;
        let tool_id = super::diagnostics::store_json(&transaction, tool_use_json.as_deref())?;
        let upsert = |kind: UsageRecordKind, sample: &UsageTotalsSample| {
            transaction
                .prepare_cached(kind.upsert_sql())
                .map_err(db_error)?
                .execute(params![
                    event.request_id,
                    event.attempt,
                    event.local_key_id,
                    event.source_id,
                    event.candidate_id,
                    event.account_id,
                    event.requested_model,
                    event.resolved_model,
                    event.wire_api.as_str(),
                    event.transport.as_str(),
                    sample.success,
                    event.http_status,
                    event.error_category,
                    sql_u64(sample.latency_ms),
                    sample.ttft_ms.map(sql_u64),
                    sample.generation_ms.map(sql_u64),
                    sample.tokens.input.map(sql_u64),
                    sample.tokens.cached_input.map(sql_u64),
                    sample.tokens.cache_write_input.map(sql_u64),
                    sample.reasoning_tokens.map(sql_u64),
                    sample.tokens.output.map(sql_u64),
                    sample.tokens.total.map(sql_u64),
                    event.service_tier.as_str(),
                    event.applied_service_tier.as_deref(),
                    Option::<&str>::None,
                    Option::<&str>::None,
                    event.error_origin().map(|origin| origin.as_str()),
                    requested_reasoning_effort,
                    effective_reasoning_effort,
                    cache_write_ttl,
                    event.client_context_id,
                    upstream_error_json,
                    image_usage_json,
                    routing_id,
                    tool_id,
                ])
                .map_err(db_error)
        };
        if record_send {
            upsert(UsageRecordKind::AttemptHistory, &send)?;
        }
        let final_request_changed =
            is_latest_attempt && upsert(UsageRecordKind::FinalRequest, &request)? > 0;
        super::diagnostics::discard_unreferenced(&transaction, routing_id, tool_id)?;
        // Usage belongs to the physical send, not to whichever send completed last.
        // A correction to an older send must update its own model/member bucket.
        if record_send {
            let aggregate =
                UsageAggregate::from_event(event, send.tokens, cache_write_ttl.as_deref());
            let previous_aggregate = previous_attempt
                .filter(|old| old.aggregated)
                .map(|old| &old.aggregate);
            if previous_aggregate != Some(&aggregate) {
                if let Some(previous_aggregate) = previous_aggregate {
                    apply_aggregate_delta(&transaction, previous_aggregate, -1)?;
                }
                apply_aggregate_delta(&transaction, &aggregate, 1)?;
            }
        }
        // `last_insert_rowid` is unchanged by an upsert that takes the
        // conflict-update path. Only run retention after a new request row;
        // otherwise replacing a request whose old id is divisible by 256
        // would rescan and rewrite the usage database repeatedly.
        let retention_applied = previous_usage.is_none()
            && final_request_changed
            && transaction.last_insert_rowid() % 256 == 0;
        if retention_applied {
            super::maintenance::archive_usage(&transaction)?;
        }
        transaction.commit().map_err(db_error)?;
        if retention_applied {
            self.clear_cached_usage_totals()?;
        } else {
            self.update_cached_usage_totals(|| {
                let previous_request = previous_usage
                    .as_ref()
                    .filter(|_| final_request_changed)
                    .map(|old| old.totals);
                (
                    recorded_totals(previous_request, previous_attempt.map(|old| old.totals)),
                    recorded_totals(
                        final_request_changed.then_some(request),
                        record_send.then_some(send),
                    ),
                )
            })?;
        }
        self.invalidate_usage_cache();
        drop(connection);
        Ok(())
    }

    pub fn clear(&self) -> Result<()> {
        let mut connection = self.lock_connection()?;
        let transaction = connection.transaction().map_err(db_error)?;
        transaction
            .execute_batch("DELETE FROM request_logs; DELETE FROM request_attempts; DELETE FROM usage_candidate_rollups; DELETE FROM usage_image_price_rollups; DELETE FROM weekly_capacity_anchors; DELETE FROM weekly_capacity_history;")
            .map_err(db_error)?;
        transaction.commit().map_err(db_error)?;
        self.clear_cached_usage_totals()?;
        self.capacity_seen.lock().map_err(lock_error)?.clear();
        self.capacity_revision.fetch_add(1, Ordering::Release);
        self.invalidate_usage_cache();
        Ok(())
    }

    pub(super) fn invalidate_usage_cache(&self) {
        self.usage_revision.fetch_add(1, Ordering::AcqRel);
        if let Ok(mut cached) = self.usage_report_cache.lock() {
            cached.clear();
        }
        if let Ok(mut cached) = self.api_equivalent_cache.lock() {
            *cached = None;
        }
    }
}

fn recorded_totals(
    request: Option<UsageTotalsSample>,
    send: Option<UsageTotalsSample>,
) -> UsageTotals {
    combine_totals(
        request
            .map(UsageTotalsSample::request_totals)
            .unwrap_or_default(),
        send.map(UsageTotalsSample::send_totals).unwrap_or_default(),
    )
}

fn is_local_pre_dispatch_rejection(event: &UsageEvent) -> bool {
    event.attempt == 0
        && event.source_id == "relay"
        && !event.success
        && (400..600).contains(&event.http_status)
        && event.error_origin() == Some(super::ErrorOrigin::Relay)
        && event.candidate_id.is_none()
        && event.account_id.is_none()
        && event.routing.is_none()
        && event.ttft_ms.is_none()
        && event.generation_ms.is_none()
        && event.input_tokens.is_none()
        && event.cached_input_tokens.is_none()
        && event.cache_write_input_tokens.is_none()
        && event.reasoning_tokens.is_none()
        && event.output_tokens.is_none()
        && event.total_tokens.is_none()
        && event.image_usage.is_none()
        && event.upstream_error.as_ref().is_none_or(|details| {
            details.error_type.as_deref() == Some("relay_adapter")
                && details.http_status == Some(event.http_status)
                && details.code.as_deref() == event.error_category.as_deref()
        })
        && event.quota_snapshot.is_none()
}

struct PreviousUsageLog {
    attempt: i64,
    aggregated: bool,
    aggregate: UsageAggregate,
    totals: UsageTotalsSample,
}

fn previous_usage_log(
    transaction: &Transaction<'_>,
    request_id: &str,
    attempt: Option<u16>,
) -> Result<Option<PreviousUsageLog>> {
    let kind = if attempt.is_some() {
        UsageRecordKind::AttemptHistory
    } else {
        UsageRecordKind::FinalRequest
    };
    let parameters = params![request_id, attempt];
    let parameters = if attempt.is_some() {
        parameters
    } else {
        &parameters[..1]
    };
    transaction
        .prepare_cached(kind.previous_sql())
        .map_err(db_error)?
        .query_row(parameters, |row| {
            let (aggregate, tokens) = UsageAggregate::from_row_with_tokens(row, 2)?;
            let image_json = row.get::<_, Option<String>>(17)?;
            let is_image = image_json.is_some();
            Ok(PreviousUsageLog {
                attempt: row.get(0)?,
                aggregated: row.get(1)?,
                aggregate: aggregate
                    .with_image(image_json.and_then(|json| serde_json::from_str(&json).ok())),
                totals: UsageTotalsSample {
                    success: row.get(12)?,
                    is_image,
                    latency_ms: rust_u64(row.get(13)?),
                    ttft_ms: row.get::<_, Option<i64>>(14)?.map(rust_u64),
                    generation_ms: row.get::<_, Option<i64>>(15)?.map(rust_u64),
                    reasoning_tokens: row.get::<_, Option<i64>>(16)?.map(rust_u64),
                    tokens,
                },
            })
        })
        .optional()
        .map_err(db_error)
}

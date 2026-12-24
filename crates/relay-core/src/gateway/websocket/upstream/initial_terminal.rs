use super::super::*;
use super::recovery::{ContinuationRejection, ContinuationRepair};
use super::telemetry::{
    record_connect_affinity_miss, record_connect_rejection, record_connect_repair,
    record_identifier_repair,
};
use super::{ConnectProgress, ConnectScope};
use crate::gateway::errors::{RejectionBody, prompt_cache_write_rejected, retryable_failure};
use crate::gateway::execution::settle_repaired_candidate;

#[cfg(test)]
#[path = "initial_terminal/tests.rs"]
mod tests;

pub(in crate::gateway::websocket) enum TerminalAction {
    Continue,
    Break,
    Proceed(Option<FailureState>),
}

pub(in crate::gateway::websocket) fn handle_initial_terminal(
    terminal: &EventTerminal,
    body: &RejectionBody<'_>,
    scope: &mut ConnectScope<'_>,
    progress: &mut ConnectProgress<'_>,
) -> Result<TerminalAction, GatewayFailure> {
    // Repairing IDs, history or cache settings also sends a second turn.
    // Require the same proof of non-execution as for HTTP fallback.
    if terminal.outcome != Some(TerminalOutcome::Failure)
        || !terminal.attempt_failure(false).execution.is_pre_execution()
    {
        return Ok(TerminalAction::Proceed(None));
    }
    let (status, category) = resolved_terminal_failure(terminal);
    if matches!(
        category,
        error_codes::STREAM_INVALID
            | error_codes::UPSTREAM_TURN_RATE_LIMITED
            | error_codes::UPSTREAM_SESSION_BUDGET_EXCEEDED
    ) {
        // A terminal limit is not permission to repair or replay a turn.
        return Ok(TerminalAction::Proceed(None));
    }
    let repaired_prefix = scope
        .request
        .repair_item_ids(progress.repairs, body.bytes());
    if repaired_prefix
        || scope
            .request
            .repair_legacy_tool_links(progress.repairs, body)
    {
        settle_repaired_candidate(progress.tried, scope.lease);
        record_identifier_repair(&scope.trace());
        if repaired_prefix {
            *progress.last_failure = None;
        }
        return Ok(TerminalAction::Continue);
    }
    let rejection = ContinuationRejection::new(status, category, body, scope.request);
    if let Some(repair) = rejection.try_repair(scope, progress.repairs)? {
        let failure =
            classified_terminal_failure(status, category, scope.source_error_origin, terminal);
        match repair {
            ContinuationRepair::MissingParent => {
                record_connect_affinity_miss(&scope.trace(), status);
                settle_repaired_candidate(progress.tried, scope.lease);
            }
            ContinuationRepair::StaleToolHistory | ContinuationRepair::ModelSwitch => {
                record_connect_repair(&scope.trace(), &failure);
                scope.lease.settle_rotation_repair(now_ms());
            }
        }
        *progress.last_failure = Some(failure);
        return Ok(TerminalAction::Continue);
    }
    Ok(settle_initial_rejection(
        &rejection,
        prompt_cache_write_rejected(body.bytes()),
        terminal,
        scope,
        progress,
    ))
}

fn settle_initial_rejection(
    rejection: &ContinuationRejection<'_>,
    cache_write_rejected: bool,
    terminal: &EventTerminal,
    scope: &mut ConnectScope<'_>,
    progress: &mut ConnectProgress<'_>,
) -> TerminalAction {
    let status = rejection.status;
    let category = rejection.category;
    let failure_state = settle_route_failure(
        scope.runtime,
        scope.lease,
        scope.route,
        &terminal.attempt_failure(false),
        &terminal.headers,
    );
    if !cache_write_rejected
        && !rejection.affinity_miss
        && !retryable_failure(status, category, scope.request.has_previous_response_id())
    {
        return TerminalAction::Proceed(Some(failure_state));
    }
    let failure =
        classified_terminal_failure(status, category, scope.source_error_origin, terminal);
    let action = if rejection.affinity_miss && !cache_write_rejected {
        rejection.record_missing_parent(scope, progress);
        if scope.response_affinity_hit {
            TerminalAction::Break
        } else {
            TerminalAction::Continue
        }
    } else {
        if cache_write_rejected {
            scope.runtime.reject_prompt_affinity(scope.lease);
        }
        record_connect_rejection(
            &scope.trace(),
            &failure,
            Some(crate::AttemptOutcome::RetrySelection),
            Some(failure_state),
        );
        if !cache_write_rejected {
            scope
                .request
                .ownership
                .release_failed_preference(scope.response_affinity_hit, scope.lease);
        }
        TerminalAction::Continue
    };
    *progress.last_failure = Some(failure);
    action
}

fn classified_terminal_failure(
    status: StatusCode,
    category: &'static str,
    origin: ErrorOrigin,
    terminal: &EventTerminal,
) -> GatewayFailure {
    GatewayFailure::classified(status, category, origin)
        .with_upstream_error(terminal.upstream_error.clone())
        .with_retry_hint(terminal.body_hint)
}

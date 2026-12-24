use super::*;
use crate::error_codes;

mod rate_limit;

pub(crate) use rate_limit::{RateLimitBodyHint, rate_limit_body_hint_value};
#[cfg(test)]
pub(crate) use rate_limit::{rate_limit_body_hint_at, retry_after_ms};

pub(crate) fn settle_attempt_failure(
    runtime: &GatewayRuntime,
    lease: &crate::runtime::CandidateLease,
    model: &str,
    failure: &AttemptFailure,
    headers: &reqwest::header::HeaderMap,
) -> FailureState {
    let category = runtime.effective_upstream_category(failure.category);
    settle_with_cooldown(runtime, lease, model, failure, category, headers)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn settle_classified_failure(
    runtime: &GatewayRuntime,
    lease: &crate::runtime::CandidateLease,
    model: &str,
    status: StatusCode,
    category: &'static str,
    headers: &reqwest::header::HeaderMap,
    hint: RateLimitBodyHint,
) -> FailureState {
    let category = runtime.effective_upstream_category(category);
    let failure = AttemptFailure::classified_with_hint(status, category, hint);
    settle_with_cooldown(runtime, lease, model, &failure, category, headers)
}

fn settle_with_cooldown(
    runtime: &GatewayRuntime,
    lease: &crate::runtime::CandidateLease,
    model: &str,
    failure: &AttemptFailure,
    cooldown_category: &str,
    headers: &reqwest::header::HeaderMap,
) -> FailureState {
    // Operator policy sets the cooldown scope without rewriting observed execution.
    let now = SystemTime::now();
    let cooldown = failure_cooldown(CooldownInput {
        runtime,
        candidate_id: lease.candidate_id(),
        model,
        status: failure.status,
        category: cooldown_category,
        headers,
        hint: failure.cooldown_hint,
        now,
    });
    failure.settle_rotation_rejection(runtime, lease, cooldown, crate::unix_time_ms_at(now));
    current_failure_state(runtime, lease.candidate_id(), model)
}

pub(crate) fn settle_route_failure(
    runtime: &GatewayRuntime,
    lease: &crate::runtime::CandidateLease,
    route: &ExecutorRoute,
    failure: &AttemptFailure,
    headers: &reqwest::header::HeaderMap,
) -> FailureState {
    settle_attempt_failure(runtime, lease, &route.source_model, failure, headers)
}

/// Compute a provider-scoped block without mutating admission state. The
/// caller must install it in the same critical section as lease settlement.
pub(crate) struct CooldownInput<'a> {
    pub(crate) runtime: &'a GatewayRuntime,
    pub(crate) candidate_id: &'a str,
    pub(crate) model: &'a str,
    pub(crate) status: StatusCode,
    pub(crate) category: &'a str,
    pub(crate) headers: &'a reqwest::header::HeaderMap,
    pub(crate) hint: RateLimitBodyHint,
    pub(crate) now: SystemTime,
}

pub(crate) fn failure_cooldown(cooldown_input: CooldownInput<'_>) -> Option<CooldownRequest<'_>> {
    let CooldownInput {
        runtime,
        candidate_id,
        model,
        status,
        category,
        headers,
        hint,
        now: now_system,
    } = cooldown_input;
    if !failure_category_requires_cooldown(category) {
        return None;
    }
    let status = canonical_upstream_status(status, category);
    // A relayed ChatGPT subscription reset is not the API key's own quota window.
    let relayed_subscription = status == StatusCode::TOO_MANY_REQUESTS
        && hint.chatgpt_subscription
        && error_codes::ProviderLimit::for_category(category).is_none()
        && !runtime.is_chatgpt_account(candidate_id);
    let category = if relayed_subscription {
        error_codes::UPSTREAM_RATE_LIMITED
    } else {
        category
    };
    if status == StatusCode::UNAUTHORIZED
        && category == error_codes::UPSTREAM_UNAUTHORIZED
        && runtime.is_basis_points_account(candidate_id)
    {
        // The rejected bearer is expired by the token authority. A later
        // request must be able to acquire a replacement, without a global
        // authentication pause delaying that recovery.
        return None;
    }
    let now = crate::unix_time_ms_at(now_system);
    let provider_clock = hint
        .with_retry_headers_at(headers, now_system)
        .retry_clock_for_account(!relayed_subscription);
    let explicit = provider_clock.is_some() || category == error_codes::UPSTREAM_ROUTE_DEGRADED;
    let reason = failure_cooldown_reason(status, category, explicit);
    if reason == CooldownReason::Transient {
        return None;
    }
    let basis_points_rate_limit =
        status == StatusCode::TOO_MANY_REQUESTS && runtime.is_basis_points_account(candidate_id);
    let basis_points_model_permission = status == StatusCode::FORBIDDEN
        && category == error_codes::UPSTREAM_MODEL_UNAVAILABLE
        && runtime.is_basis_points_account(candidate_id);
    let scope = if status == StatusCode::TOO_MANY_REQUESTS {
        rate_limit_scope(category, hint.global && !relayed_subscription, model)
    } else if category.starts_with("upstream_model_")
        || matches!(
            category,
            error_codes::UPSTREAM_OVERLOADED
                | error_codes::UPSTREAM_CANDIDATE_REJECTED
                | error_codes::IMAGE_GENERATION_NOT_ENABLED
        )
    {
        model
    } else {
        "*"
    };
    let transient_forbidden = category == error_codes::UPSTREAM_EDGE_CHALLENGE
        || status == StatusCode::FORBIDDEN
            && matches!(
                category,
                error_codes::UPSTREAM_FORBIDDEN | error_codes::UPSTREAM_STATUS
            );
    let fallback = if transient_forbidden {
        TRANSIENT_FORBIDDEN_COOLDOWN_MS
    } else if scope == "*"
        && matches!(
            status,
            StatusCode::UNAUTHORIZED | StatusCode::PAYMENT_REQUIRED | StatusCode::FORBIDDEN
        )
        || error_codes::ProviderLimit::for_category(category).is_some()
        || matches!(
            category,
            error_codes::UPSTREAM_QUOTA_EXHAUSTED | error_codes::UPSTREAM_ROUTE_DEGRADED
        )
    {
        MAX_RATE_LIMIT_COOLDOWN_MS
    } else if status == StatusCode::TOO_MANY_REQUESTS {
        if basis_points_rate_limit {
            crate::providers::chatgpt::BASIS_POINTS_RATE_LIMIT_COOLDOWN_MS
        } else {
            1_000
        }
    } else {
        TRANSIENT_COOLDOWN_MS
    };
    let mut duration_ms = provider_clock
        .map(|clock| clock.not_before_ms.saturating_sub(now))
        .unwrap_or(fallback);
    if basis_points_rate_limit {
        // Millisecond token-bucket hints must not recycle a saturated BPS route immediately.
        duration_ms =
            duration_ms.max(crate::providers::chatgpt::BASIS_POINTS_RATE_LIMIT_COOLDOWN_MS);
    }
    if basis_points_model_permission {
        duration_ms = duration_ms.max(30 * 60 * 1_000);
    }
    // SIWC owns its short transient retry backoff for an explicit temporary
    // rejection; a behavior-wide cooldown would park that retry behind it.
    let siwc_transient_retry =
        runtime.is_siwc_account(candidate_id) && hint.explicit_transient_rejection;
    if reason.is_rate_limit()
        && provider_clock.is_none()
        && !siwc_transient_retry
        && let Some(behavior) = runtime.candidate_behavior(candidate_id)
    {
        duration_ms = duration_ms.max(behavior.cooldown_ms);
    }
    let retry_at_ms = now.saturating_add(source_cooldown_ms(
        duration_ms,
        runtime.source_recovery_delay_ms(candidate_id),
        explicit,
    ));
    Some(CooldownRequest {
        scope,
        retry_at_ms,
        reason,
        provider_clock,
    })
}

pub(crate) fn current_failure_state(
    runtime: &GatewayRuntime,
    candidate_id: &str,
    model: &str,
) -> FailureState {
    let (consecutive_failures, cooldown, provider_backoff) =
        runtime.failure_state_for(candidate_id, model, now_ms());
    FailureState {
        consecutive_failures,
        retry_at_ms: cooldown.as_ref().map(|(_, at)| *at),
        cooldown_scope: cooldown.map(|(scope, _)| scope),
        provider_backoff,
    }
}

pub(super) fn rate_limit_scope<'a>(category: &str, global_hint: bool, model: &'a str) -> &'a str {
    use error_codes::ProviderLimit;
    match ProviderLimit::for_category(category) {
        Some(ProviderLimit::Daily | ProviderLimit::Quota) => model,
        Some(_) => "*",
        None if global_hint || category == error_codes::UPSTREAM_QUOTA_EXHAUSTED => "*",
        None => model,
    }
}

pub(crate) fn failure_cooldown_reason(
    status: StatusCode,
    category: &str,
    explicit_retry_after: bool,
) -> CooldownReason {
    if category == error_codes::UPSTREAM_BILLING_ERROR {
        return CooldownReason::Billing;
    }
    if category == error_codes::UPSTREAM_INSUFFICIENT_BALANCE {
        return CooldownReason::InsufficientBalance;
    }
    if status == StatusCode::TOO_MANY_REQUESTS {
        if let Some(limit) = error_codes::ProviderLimit::for_category(category) {
            return CooldownReason::ProviderLimit(limit);
        }
        return if category == error_codes::UPSTREAM_QUOTA_EXHAUSTED {
            CooldownReason::QuotaExhausted
        } else {
            CooldownReason::RateLimit
        };
    }
    if explicit_retry_after
        || matches!(
            status,
            StatusCode::UNAUTHORIZED | StatusCode::PAYMENT_REQUIRED | StatusCode::FORBIDDEN
        )
        || matches!(
            category,
            error_codes::UPSTREAM_UNAUTHORIZED
                | error_codes::UPSTREAM_ACCOUNT_DISABLED
                | error_codes::UPSTREAM_USAGE_NOT_INCLUDED
                | error_codes::UPSTREAM_QUOTA_EXHAUSTED
                | error_codes::UPSTREAM_REGION_UNSUPPORTED
                | error_codes::UPSTREAM_MODEL_NOT_FOUND
                | error_codes::UPSTREAM_MODEL_UNAVAILABLE
                | error_codes::UPSTREAM_MODEL_UNSUPPORTED
                | error_codes::UPSTREAM_ROUTE_DEGRADED
                | error_codes::UPSTREAM_MODEL_CAPACITY
                | error_codes::UPSTREAM_CANDIDATE_REJECTED
                | error_codes::UPSTREAM_EDGE_CHALLENGE
                | error_codes::IMAGE_GENERATION_NOT_ENABLED
        )
    {
        CooldownReason::Mandatory
    } else {
        CooldownReason::Transient
    }
}

pub(crate) fn source_cooldown_ms(
    automatic_ms: u64,
    configured_ms: Option<u64>,
    explicit_hint: bool,
) -> u64 {
    configured_ms.map_or(automatic_ms, |configured| {
        if explicit_hint {
            automatic_ms.max(configured)
        } else {
            configured
        }
    })
}

pub(crate) fn settle_image_capability_failure(
    runtime: &GatewayRuntime,
    lease: &crate::runtime::CandidateLease,
    scope: &str,
    duration_ms: u64,
) -> FailureState {
    let now = now_ms();
    let retry_at_ms = now.saturating_add(source_cooldown_ms(
        duration_ms,
        runtime.source_recovery_delay_ms(lease.candidate_id()),
        true,
    ));
    AttemptFailure::classified_with_hint(
        StatusCode::BAD_REQUEST,
        error_codes::IMAGE_GENERATION_NOT_ENABLED,
        RateLimitBodyHint::default(),
    )
    .settle_rotation_rejection(
        runtime,
        lease,
        Some(CooldownRequest {
            scope,
            retry_at_ms,
            reason: CooldownReason::Mandatory,
            provider_clock: None,
        }),
        now,
    );
    current_failure_state(runtime, lease.candidate_id(), scope)
}

pub(crate) fn apply_failure_state(event: &mut UsageEvent, state: FailureState) {
    event.cooldown_scope = state.cooldown_scope;
    event.retry_at_ms = state.retry_at_ms;
    event.consecutive_failures = Some(state.consecutive_failures);
    if let Some(routing) = event.routing.as_mut() {
        routing.provider_backoff = state.provider_backoff;
    }
}

use super::*;
use crate::error_codes::ProviderLimit;
use crate::gateway::streaming::parse_sse_event;
use retry_hints::{reserve, runtime};

const LIMITED: StatusCode = StatusCode::TOO_MANY_REQUESTS;

fn google(id: &str, delay: &str) -> Value {
    json!({"error":{"code":429,"status":"RESOURCE_EXHAUSTED","message":"Quota exceeded",
    "details":[
        {"@type":"type.googleapis.com/google.rpc.QuotaFailure","violations":[{"quotaId":id}]},
        {"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":delay}
    ]}})
}

fn cases() -> [(Value, ProviderLimit); 8] {
    let openai = |code| json!({"error":{"code":code,"message":"You exceeded your current quota"}});
    let messages = |code| {
        json!({"type":"error","error":{
            "type":"rate_limit_error","details":{"error_code":code}
        }})
    };
    [
        (openai("api_key_spend_limit_exceeded"), ProviderLimit::Key),
        (
            openai("project_spend_limit_exceeded"),
            ProviderLimit::Project,
        ),
        (
            openai("organization_spend_limit_exceeded"),
            ProviderLimit::Organization,
        ),
        (
            openai("organization_usage_limit_exceeded"),
            ProviderLimit::Usage,
        ),
        (
            messages("enforced_spend_limit_reached"),
            ProviderLimit::Tier,
        ),
        (
            messages("contract_spend_limit_reached"),
            ProviderLimit::Contract,
        ),
        (
            google("GenerateRequestsPerDayPerProjectPerModel-FreeTier", ""),
            ProviderLimit::Daily,
        ),
        (
            json!({"event_type":"error","error":{"code":"quota_exceeded"}}),
            ProviderLimit::Quota,
        ),
    ]
}

#[tokio::test]
async fn scoped_limits_pause_only_the_affected_route_without_retry_or_subscription_writes() {
    for (payload, limit) in cases() {
        let runtime = runtime(0);
        let lease = reserve(&runtime).await;
        lease.begin_rotation_http_dispatch().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-should-retry", HeaderValue::from_static("true"));
        let body = payload.to_string();
        let before = now_ms();
        let failure = AttemptFailure::from_rejection(
            LIMITED,
            &RejectionBody::new(body.as_bytes()),
            Some(&headers),
        );
        assert_eq!(failure.category, limit.category(), "{payload}");
        assert_eq!(failure.status, LIMITED);
        assert!(!failure_category_affects_account_state(failure.category));
        assert_eq!(failure.downstream_retry_advice(), Some(false));
        assert!(!retryable_recovery_wait(LIMITED, failure.category, false));
        let can_retry =
            |transport| can_retry_http_rejection(transport, LIMITED, &failure, false, false);
        assert!(can_retry(AccountTransport::NativeResponses));
        assert!(!can_retry(AccountTransport::Siwc));
        let state = settle_attempt_failure(&runtime, &lease, "model-a", &failure, &headers);
        let model_only = matches!(limit, ProviderLimit::Daily | ProviderLimit::Quota);
        let scope = if model_only { "model-a" } else { "*" };
        assert_eq!(state.cooldown_scope.as_deref(), Some(scope));
        assert!(state.retry_at_ms.unwrap() >= before + MAX_RATE_LIMIT_COOLDOWN_MS);
        assert!(state.provider_backoff.is_none());
        assert!(!lease.has_transient_retry());
        let reason = cooldown::failure_cooldown_reason(LIMITED, failure.category, false);
        assert_eq!(reason, CooldownReason::ProviderLimit(limit));
        let response = cooldown_error(
            state.retry_at_ms.unwrap(),
            None,
            reason,
            ErrorOrigin::Relay,
            None,
        );
        assert_eq!(response.status(), LIMITED);
        assert_eq!(response.headers()["x-should-retry"], "false");
        assert!(!response.headers().contains_key(RETRY_AFTER));
        let bytes = to_bytes(response.into_body(), 8192).await.unwrap();
        let error = serde_json::from_slice::<Value>(&bytes).unwrap();
        assert_eq!(
            error["error"]["code"],
            error_codes::public_code(failure.category)
        );
    }
}

#[test]
fn terminal_limit_is_not_permission_to_replay_even_before_the_first_delta() {
    for (payload, limit) in cases() {
        let event = parse_sse_event(format!("event: error\ndata: {payload}\n\n").as_bytes());
        assert_eq!(event.error_category, Some(limit.category()));
        let body = event.into_body_failure(false);
        let failure = body.attempt_for_transport(AccountTransport::NativeResponses);
        assert_eq!(failure.execution.certainty, ExecutionCertainty::Unknown);
        assert!(!can_retry_http_rejection(
            AccountTransport::NativeResponses,
            LIMITED,
            &failure,
            false,
            false,
        ));
    }
    for payload in [
        json!({"type":"error","code":"api_key_spend_limit_exceeded"}),
        json!({"type":"response.failed","response":{"error":{"code":"api_key_spend_limit_exceeded"}}}),
    ] {
        let event = UpstreamEvent::new(&payload);
        assert_eq!(
            event.failure_category(event.json_type()),
            Some(ProviderLimit::Key.category())
        );
    }
}

#[test]
fn rpm_and_ambiguous_limits_do_not_zero_quota_or_borrow_a_budget_discriminator() {
    for payload in [
        json!({"error":{"type":"rate_limit_error","details":{"error_code":"ramp_limit_exceeded"}}}),
        json!({"error":{"code":"rate_limit_exceeded","message":"Quota exceeded"}}),
        json!({"error":{"message":"api_key_spend_limit_exceeded"}}),
        json!({"error":{"message":"Quota exceeded"}}),
        json!({"error":{"message":"You exceeded your current quota"}}),
        json!({"error":{"code":"unknown"},"response":{"error":{"code":"api_key_spend_limit_exceeded"}}}),
        json!({"error":{"type":"rate_limit_error","message":"enforced_spend_limit_reached"}}),
        google("GenerateContentPaidTierInputTokensPerModelPerMinute", "1s"),
        google("GenerateRequestsPerDaylight", "1s"),
    ] {
        assert_eq!(
            classify_upstream_error_value(LIMITED, &payload).category,
            error_codes::UPSTREAM_RATE_LIMITED
        );
    }
    let duplicate = r#"{"error":{"code":"unknown","code":"api_key_spend_limit_exceeded"}}"#;
    assert_eq!(
        classify_upstream_error(LIMITED, Some(duplicate.as_bytes())).category,
        error_codes::UPSTREAM_RATE_LIMITED
    );
    assert!(!parse_sse_event(format!("data: {duplicate}\n\n").as_bytes()).valid);
    for status in [
        StatusCode::UNAUTHORIZED,
        StatusCode::FORBIDDEN,
        StatusCode::BAD_GATEWAY,
    ] {
        let payload = json!({"error":{"code":"project_spend_limit_exceeded"}});
        assert_eq!(
            classify_upstream_error_value(status, &payload),
            classify_upstream_error(status, None)
        );
    }
}

#[test]
fn unknown_429_cannot_infer_auth_billing_or_quota_from_prose_or_another_envelope() {
    for body in [
        r#"{"error":{"code":"unknown","message":"not insufficient balance"}}"#,
        r#"{"error":{"message":"expired_token or usage limit reached"}}"#,
        r#"{"error":{"code":"future_quota_hint","type":"usage_limit_reached"}}"#,
        r#"{"error":{"code":"unknown"},"body":{"error":{"code":"insufficient_quota"}}}"#,
        r#"{"error":{"code":"unknown"},"detail":{"code":"turn_rate_limit_exceeded"}}"#,
        r#"{"error":null,"response":{"error":{"code":"insufficient_quota"}}}"#,
        r#"{"error":{"code":42,"type":"insufficient_quota"}}"#,
        r#"{"error":{"code":"unknown","code":"credit_balance_exhausted"}}"#,
        r#"{"error":{"message":"usage_limit_reached""#,
        "insufficient_balance",
        "invalid or expired token",
    ] {
        let failure = AttemptFailure::status_with_body(LIMITED, Some(body.as_bytes()));
        assert_eq!(
            failure.category,
            error_codes::UPSTREAM_RATE_LIMITED,
            "{body}"
        );
        assert_eq!(failure.status, LIMITED);
        assert_eq!(
            cooldown::failure_cooldown_reason(LIMITED, failure.category, false),
            CooldownReason::RateLimit
        );
        assert_eq!(
            cooldown::rate_limit_scope(failure.category, failure.cooldown_hint.global, "model-a"),
            "model-a"
        );
        assert!(!failure.cooldown_hint.global, "{body}");
        assert!(!failure.cooldown_hint.chatgpt_subscription);
        assert!(!failure.cooldown_hint.siwc_usage_limit);
        assert!(!failure.cooldown_hint.explicit_transient_rejection);
        assert!(!can_retry_http_rejection(
            AccountTransport::Siwc,
            LIMITED,
            &failure,
            false,
            false,
        ));
    }
}

#[test]
fn primary_turn_limit_remains_terminal_without_a_route_cooldown() {
    for payload in [
        json!({"error":{"code":"turn_rate_limit_exceeded"}}),
        json!({"detail":{"code":"turn_rate_limit_exceeded"}}),
        json!({"error_code":"turn_rate_limit_exceeded"}),
        json!({"body":{"code":"turn_rate_limit_exceeded"}}),
        json!({"response":{"code":"turn_rate_limit_exceeded"}}),
    ] {
        let failure =
            AttemptFailure::status_with_body(LIMITED, Some(payload.to_string().as_bytes()));
        assert_eq!(failure.category, error_codes::UPSTREAM_TURN_RATE_LIMITED);
        assert!(!failure_category_requires_cooldown(failure.category));
        assert!(!can_retry_http_rejection(
            AccountTransport::NativeResponses,
            LIMITED,
            &failure,
            false,
            false,
        ));
    }
}

#[tokio::test]
async fn model_throttle_ignores_secondary_quota_hints_and_keeps_retry_after() {
    let runtime = runtime(0);
    let lease = reserve(&runtime).await;
    lease.begin_rotation_http_dispatch().unwrap();
    let mut headers = HeaderMap::new();
    headers.insert(RETRY_AFTER, HeaderValue::from_static("17"));
    let body = RejectionBody::new(
        br#"{"error":{"code":"rate_limit_exceeded","type":"insufficient_quota","message":"invalid_api_key"},
            "response":{"error":{"code":"usage_limit_reached","resets_in_seconds":3600,
                "message":"Please try again in 600s."}}}"#,
    );
    let before = now_ms();
    let failure = AttemptFailure::from_rejection(LIMITED, &body, Some(&headers));
    assert_eq!(failure.category, error_codes::UPSTREAM_RATE_LIMITED);
    assert!(!failure.cooldown_hint.global);
    assert!(!failure.cooldown_hint.chatgpt_subscription);
    let clock = failure.cooldown_hint.retry_clock_for_account(true).unwrap();
    assert_eq!(clock.not_before_ms - clock.observed_at_ms.unwrap(), 17_000);
    let state = settle_attempt_failure(&runtime, &lease, "model-a", &failure, &headers);
    assert_eq!(state.cooldown_scope.as_deref(), Some("model-a"));
    assert!(state.retry_at_ms.unwrap() >= before + 17_000);
}

#[test]
fn retry_info_obeys_duration_syntax_rounds_up_and_keeps_the_longer_header() {
    for (delay, expected) in [
        ("33s", Some(33000)),
        ("0.000000001s", Some(1)),
        ("1.23456s", Some(1235)),
        ("999999s", Some(MAX_RATE_LIMIT_RETRY_HINT_MS)),
        ("0s", None),
        ("-1s", None),
        ("1.2", None),
        ("1e2s", None),
        ("1.s", None),
        ("1.1234567890s", None),
    ] {
        let payload = google("GenerateRequestsPerMinutePerProjectPerModel", delay);
        let hint = rate_limit_body_hint_value(&payload, UNIX_EPOCH);
        assert_eq!(hint.client_retry_at_ms(true, false), expected, "{delay}");
        let mut headers = HeaderMap::new();
        headers.insert(RETRY_AFTER, HeaderValue::from_static("60"));
        let hint = hint.with_retry_headers_at(&headers, UNIX_EPOCH);
        assert_eq!(
            hint.client_retry_at_ms(true, false),
            expected.max(Some(60000))
        );
    }
}

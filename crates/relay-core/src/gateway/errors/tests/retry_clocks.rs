use super::*;
use crate::scheduler::ProviderClock;

#[test]
fn normalized_clocks_keep_error_results_compact() {
    assert!(std::mem::size_of::<AttemptFailure>() <= 128);
    assert_eq!(
        std::mem::size_of::<Result<(), Box<AttemptFailure>>>(),
        std::mem::size_of::<usize>(),
    );
}

fn observed() -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(1_700_000_000_900)
}

fn headers(value: &'static str) -> reqwest::header::HeaderMap {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(RETRY_AFTER, HeaderValue::from_static(value));
    headers
}

#[test]
fn retry_headers_are_normalized_once_even_after_their_deadline() {
    let now = observed();
    for value in ["0", "10", "Tue, 14 Nov 2023 22:13:30 GMT"] {
        let headers = headers(value);
        let hint = RateLimitBodyHint::default().with_retry_headers_at(&headers, now);
        let expected = hint.retry_clock_for_account(true).unwrap();
        for elapsed in [1, 5, 20] {
            let later = hint.with_retry_headers_at(&headers, now + Duration::from_secs(elapsed));
            assert_eq!(later.retry_clock_for_account(true), Some(expected));
            assert_eq!(
                later.client_retry_at_ms(false, true),
                Some(expected.not_before_ms)
            );
        }
    }
}

#[test]
fn immediate_and_saturated_retry_deadlines_remain_present() {
    assert_eq!(
        RateLimitBodyHint::default().client_retry_at_ms(false, true),
        None
    );
    let hint = RateLimitBodyHint::default().with_retry_headers_at(&headers("0"), UNIX_EPOCH);
    assert_eq!(hint.client_retry_at_ms(false, true), Some(0));
    assert_eq!(
        hint.retry_clock_for_account(true),
        Some(ProviderClock::new(0, None))
    );
    for observation in [None, Some(0), Some(u64::MAX - 1)] {
        let clock = ProviderClock::new(u64::MAX, observation);
        let hint = RateLimitBodyHint::from_clock(Some(clock), false);
        assert_eq!(hint.retry_clock_for_account(true), Some(clock));
    }
}

#[test]
fn header_and_body_hints_compare_deadlines_instead_of_relative_durations() {
    let now = observed();
    let hint = cooldown::rate_limit_body_hint_at(br#"{"retry_after":60}"#, now)
        .with_retry_headers_at(&headers("20"), now + Duration::from_secs(50));
    assert_eq!(
        hint.retry_clock_for_account(true),
        Some(ProviderClock::new(
            1_700_000_070_900,
            Some(1_700_000_050_900)
        ))
    );
}

#[test]
fn deferred_stream_hints_keep_the_selected_deadline_and_its_observation() {
    let now = observed();
    let mut hint = cooldown::rate_limit_body_hint_at(br#"{"retry_after":60}"#, now);
    let later =
        cooldown::rate_limit_body_hint_at(br#"{"retry_after":20}"#, now + Duration::from_secs(50));
    hint.merge_retry_clocks(&later);
    let expected = ProviderClock::new(1_700_000_070_900, Some(1_700_000_050_900));
    assert_eq!(hint.retry_clock_for_account(true), Some(expected));
    hint.merge_retry_clocks(&cooldown::rate_limit_body_hint_at(
        br#"{"retry_after":5}"#,
        now + Duration::from_secs(60),
    ));
    assert_eq!(hint.retry_clock_for_account(true), Some(expected));
    hint.merge_retry_clocks(&cooldown::rate_limit_body_hint_at(
        br#"{"retry_after":10}"#,
        now + Duration::from_secs(60),
    ));
    assert_eq!(hint.retry_clock_for_account(true), Some(expected));
}

#[test]
fn deferred_retry_evidence_does_not_replace_the_original_header() {
    let now = observed();
    let mut initial = headers("5");
    initial.insert("x-should-retry", HeaderValue::from_static("false"));
    let mut hint = cooldown::rate_limit_body_hint_at(
        br#"{"error":{"code":"usage_limit_reached","resets_in_seconds":20,"retry_after":30}}"#,
        now,
    )
    .with_retry_headers_at(&initial, now);
    let now_ms = crate::unix_time_ms_at(now);
    assert_eq!(
        hint.retry_clock_for_account(true),
        Some(ProviderClock::new(now_ms + 20_000, Some(now_ms)))
    );

    let observed_later = now + Duration::from_secs(10);
    let later = cooldown::rate_limit_body_hint_at(
        br#"{"error":{"code":"usage_limit_reached","resets_in_seconds":50,"retry_after":20}}"#,
        observed_later,
    )
    .with_retry_headers_at(&headers("25"), observed_later);
    hint.merge_retry_clocks(&later);
    assert_eq!(
        hint.retry_clock_for_account(true),
        Some(ProviderClock::new(now_ms + 60_000, Some(now_ms + 10_000)))
    );
    assert_eq!(
        hint.retry_clock_for_account(false),
        Some(ProviderClock::new(now_ms + 35_000, Some(now_ms + 10_000)))
    );
    assert_eq!(hint.client_retry_at_ms(false, true), Some(now_ms + 5_000));
    assert_eq!(hint.should_retry, Some(false));
}

#[test]
fn relayed_subscription_clocks_keep_explicit_retry_evidence_separate() {
    let now = observed();
    for (header, expected_source_deadline) in [("5", 1_700_000_010_900), ("15", 1_700_000_018_900)]
    {
        let hint = cooldown::rate_limit_body_hint_at(
            br#"{"error":{"code":"usage_limit_reached","resets_in_seconds":3600,"retry_after":10}}"#,
            now,
        )
        .with_retry_headers_at(&headers(header), now + Duration::from_secs(3));
        assert_eq!(
            hint.retry_clock_for_account(false).unwrap().not_before_ms,
            expected_source_deadline
        );
        assert_eq!(
            hint.retry_clock_for_account(true).unwrap().not_before_ms,
            1_700_003_600_900
        );
    }
}

#[test]
fn outgoing_retry_after_uses_the_remaining_interval() {
    let observed = SystemTime::now() - Duration::from_secs(20);
    for (status, category) in [
        (
            StatusCode::TOO_MANY_REQUESTS,
            error_codes::UPSTREAM_RATE_LIMITED,
        ),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            error_codes::UPSTREAM_UNAVAILABLE,
        ),
    ] {
        let hint = RateLimitBodyHint::default().with_retry_headers_at(&headers("30"), observed);
        let failure = AttemptFailure::classified_with_hint(status, category, hint);
        let failure = AttemptFailure::after_exhausted_attempts(true, Some(failure));
        let response = crate::gateway::execution::attempt_error_response(
            failure,
            None,
            crate::ErrorOrigin::Provider,
            "synthetic-request",
        );
        assert_eq!(response.status(), status);
        let seconds = response.headers()[RETRY_AFTER]
            .to_str()
            .unwrap()
            .parse::<u64>()
            .unwrap();
        assert!((1..=10).contains(&seconds), "remaining delay: {seconds}");
        if status == StatusCode::SERVICE_UNAVAILABLE {
            assert_eq!(response.headers()["x-should-retry"], "false");
        }
    }
}

#[test]
fn hop_only_retry_after_delays_local_recovery_without_becoming_client_metadata() {
    let now = observed();
    let mut headers = headers("120");
    headers.insert(
        "connection",
        HeaderValue::from_static("Retry-After, X-Should-Retry"),
    );
    headers.insert("x-should-retry", HeaderValue::from_static("true"));
    let hint = cooldown::rate_limit_body_hint_at(br#"{"retry_after":20}"#, now)
        .with_retry_headers_at(&headers, now);
    let now_ms = crate::unix_time_ms_at(now);
    assert_eq!(
        hint.retry_clock_for_account(true),
        Some(ProviderClock::new(now_ms + 120_000, Some(now_ms)))
    );
    assert_eq!(hint.client_retry_at_ms(true, true), Some(now_ms + 20_000));
    assert_eq!(hint.client_retry_at_ms(false, true), None);
    assert_eq!(hint.should_retry, None);
}

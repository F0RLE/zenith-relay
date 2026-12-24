use super::*;

#[tokio::test(start_paused = true)]
async fn rate_limit_recovery_stays_bounded_without_persistent_wait() {
    let budget = SharedRequestBudget::for_incoming_request(8);
    budget.configure_retry_window(600_000, false);
    // The limit begins at the refusal, not at request creation or generation.
    tokio::time::advance(std::time::Duration::from_secs(600)).await;
    assert!(budget.start_dispatch().is_some());
    budget.limit_rate_limit_recovery(600_000);
    let deadline = Instant::now() + Duration::from_secs(30);
    tokio::time::advance(std::time::Duration::from_secs(20)).await;
    let handoff = budget.clone();
    handoff.configure_retry_window(600_000, false);
    handoff.begin_recovery_pass();
    handoff.limit_rate_limit_recovery(600_000);
    assert_eq!(handoff.wait_deadlines(false).deadline(), Some(deadline));
    assert_eq!(handoff.retry_wait_deadline(600_000), deadline);
    assert!(handoff.start_dispatch().is_some());
    tokio::time::advance(std::time::Duration::from_secs(10)).await;
    assert!(!budget.can_dispatch());
    assert!(handoff.start_wire_attempt().is_none());
}

#[tokio::test(start_paused = true)]
async fn rate_limit_recovery_respects_a_shorter_configured_window() {
    let budget = SharedRequestBudget::for_incoming_request(8);
    budget.configure_retry_window(1_000, false);
    budget.limit_rate_limit_recovery(1_000);
    tokio::time::advance(std::time::Duration::from_secs(1)).await;
    budget.configure_retry_window(600_000, false);
    assert!(!budget.can_dispatch());
}

#[tokio::test(start_paused = true)]
async fn persistent_rate_limit_wait_preserves_dispatch_and_wire_limits() {
    let budget = SharedRequestBudget::for_incoming_request(2);
    budget.configure_retry_window(1_000, true);
    assert!(budget.start_dispatch().is_some());
    assert_eq!(budget.start_wire_attempt(), Some(1));
    budget.observe_rejection();
    budget.limit_rate_limit_recovery(1_000);
    tokio::time::advance(std::time::Duration::from_secs(60)).await;
    let handoff = budget.clone();
    handoff.begin_recovery_pass();
    handoff.configure_retry_window(1_000, true);
    assert_eq!(handoff.wait_deadlines(true).deadline(), None);
    assert!(handoff.start_dispatch().is_some());
    assert!(!budget.can_dispatch());
    for attempt in 2..=4 {
        assert_eq!(handoff.start_wire_attempt(), Some(attempt));
    }
    assert_eq!(budget.start_wire_attempt(), None);
}

#[tokio::test(start_paused = true)]
async fn disabling_persistent_wait_restores_the_original_rate_limit_deadline() {
    let budget = SharedRequestBudget::for_incoming_request(8);
    budget.configure_retry_window(1_000, false);
    budget.limit_rate_limit_recovery(1_000);
    let deadline = Instant::now() + Duration::from_secs(1);
    budget.configure_retry_window(600_000, true);
    tokio::time::advance(std::time::Duration::from_secs(60)).await;
    assert!(budget.can_dispatch());
    assert_eq!(budget.wait_deadlines(true).deadline(), None);
    budget.configure_retry_window(600_000, false);
    assert_eq!(budget.wait_deadlines(false).deadline(), Some(deadline));
    assert!(!budget.can_dispatch());
    assert!(budget.start_wire_attempt().is_none());
}

#[tokio::test(start_paused = true)]
async fn repeated_tpm_pause_fences_wire_and_dispatch_across_handoffs() {
    let budget = SharedRequestBudget::for_incoming_request(4);
    assert!(budget.start_dispatch().is_some());
    budget.observe_rejection();
    let now = crate::unix_time_ms();
    budget.with_budget(|inner| inner.defer_repeated_tpm(now + 60_000));
    let due = budget.repeated_tpm_not_before().unwrap();
    let handoff = budget.clone();
    handoff.with_budget(|inner| inner.defer_repeated_tpm(now + 1_000));
    for persistent in [true, false] {
        handoff.configure_retry_window(120_000, persistent);
        handoff.begin_recovery_pass();
        assert_eq!(handoff.repeated_tpm_not_before(), Some(due));
        assert!(handoff.can_dispatch(), "the controller can still wait");
        assert!(handoff.start_wire_attempt().is_none());
        assert!(handoff.start_dispatch().is_none());
    }
    assert_eq!(budget.dispatches(), 1);
    tokio::time::advance(due - tokio::time::Instant::now()).await;
    assert!(budget.repeated_tpm_not_before().is_none());
    assert_eq!(handoff.start_wire_attempt(), Some(1));
    assert!(handoff.start_dispatch().is_some());
    assert_eq!(budget.dispatches(), 2);
}

#[tokio::test(start_paused = true)]
async fn http_headers_deadline_cannot_be_extended_by_retry_or_transport_handoff() {
    let budget = SharedRequestBudget::for_incoming_request(4);
    let first = budget.http_headers_deadline(std::time::Duration::from_secs(30));
    tokio::time::advance(std::time::Duration::from_secs(10)).await;
    let fallback = budget.clone();
    assert_eq!(
        fallback.http_headers_deadline(std::time::Duration::from_secs(60)),
        first
    );
    let tighter = fallback.http_headers_deadline(std::time::Duration::from_secs(5));
    assert!(tighter < first);
    tokio::time::advance(std::time::Duration::from_secs(6)).await;
    assert!(
        budget.http_headers_deadline(std::time::Duration::from_secs(30))
            < tokio::time::Instant::now()
    );
    assert_eq!(budget.dispatches(), 0);
}

#[tokio::test(start_paused = true)]
async fn image_header_policy_survives_handoff_without_refunding_a_started_deadline() {
    let budget = SharedRequestBudget::for_incoming_request(4);
    assert!(!budget.is_image_generation());
    budget.mark_image_generation();
    let first = budget.http_headers_deadline(std::time::Duration::from_secs(180));
    tokio::time::advance(std::time::Duration::from_secs(10)).await;
    let handoff = budget.clone();
    assert!(handoff.is_image_generation());
    handoff.mark_image_generation();
    assert_eq!(
        handoff.http_headers_deadline(std::time::Duration::from_secs(180)),
        first
    );
    tokio::time::advance(std::time::Duration::from_secs(170)).await;
    assert_eq!(
        handoff.http_headers_deadline(std::time::Duration::from_secs(180)),
        tokio::time::Instant::now()
    );
    assert_eq!(budget.dispatches(), 0);
}

#[tokio::test(start_paused = true)]
async fn retry_window_starts_at_rejection_and_survives_transport_handoff() {
    let budget = SharedRequestBudget::for_incoming_request(8);
    budget.configure_retry_window(30_000, false);
    // Silent work is not an expired retry window.
    tokio::time::advance(std::time::Duration::from_secs(20 * 60)).await;
    assert!(budget.start_dispatch().is_some());
    budget.observe_rejection();
    let deadline = budget.retry_wait_deadline(30_000);
    tokio::time::advance(std::time::Duration::from_secs(20)).await;
    let http_fallback = budget.clone();
    assert!(http_fallback.start_dispatch().is_some());
    http_fallback.observe_rejection();
    assert_eq!(http_fallback.retry_wait_deadline(30_000), deadline);
    tokio::time::advance(std::time::Duration::from_secs(10)).await;
    assert!(!budget.can_dispatch());
    assert!(http_fallback.start_wire_attempt().is_none());
    http_fallback.with_budget(|budget| {
        assert_eq!(
            budget.start_dispatch_with_charge(DispatchCharge::GenerationAndWire),
            None
        );
        assert_eq!((budget.dispatches(), budget.wire_attempts()), (2, 0));
    });
}

#[tokio::test(start_paused = true)]
async fn persistent_wait_changes_neither_execution_budget_nor_original_window_start() {
    let budget = SharedRequestBudget::for_incoming_request(2);
    budget.configure_retry_window(1_000, false);
    assert!(budget.start_dispatch().is_some());
    budget.observe_rejection();
    budget.configure_retry_window(1_000, true);
    tokio::time::advance(std::time::Duration::from_secs(5)).await;
    assert!(budget.can_dispatch());
    budget.configure_retry_window(1_000, false);
    assert!(!budget.can_dispatch());
    budget.configure_retry_window(1_000, true);
    assert!(budget.start_dispatch().is_some());
    assert!(!budget.can_dispatch());
}

#[tokio::test(start_paused = true)]
async fn queue_and_dispatch_share_the_retry_policy_across_handoff() {
    use std::time::Duration;
    use tokio::time::{Instant, advance};

    let budget = SharedRequestBudget::for_incoming_request(4);
    budget.configure_retry_window(7_000, false);
    assert!(budget.begin_queue_wait(RequestWaitKind::Capacity));
    let queue_limit = Instant::now() + Duration::from_secs(30);
    assert_eq!(budget.wait_deadlines(true).deadline(), Some(queue_limit));
    advance(Duration::from_secs(2)).await;
    budget.finish_queue_wait();
    budget.observe_rejection();
    let retry_limit = Instant::now() + Duration::from_secs(7);
    assert_eq!(budget.wait_deadlines(true).deadline(), Some(retry_limit));

    let handoff = budget.clone();
    handoff.configure_retry_window(7_000, true);
    assert_eq!(budget.wait_deadlines(true).deadline(), None);
    assert_eq!(budget.wait_deadlines(false).deadline(), Some(queue_limit));
    advance(Duration::from_secs(8)).await;
    assert!(handoff.can_dispatch());

    handoff.configure_retry_window(7_000, false);
    assert_eq!(budget.wait_deadlines(true).deadline(), Some(retry_limit));
    assert!(!budget.can_dispatch());
    assert!(handoff.start_wire_attempt().is_none());
    assert_eq!(handoff.wait_diagnostics().unwrap().total_ms, 2_000);
}

#[tokio::test(start_paused = true)]
async fn a_shorter_recovery_phase_cannot_expire_the_queue() {
    let budget = SharedRequestBudget::for_incoming_request(4);
    assert!(budget.begin_queue_wait(RequestWaitKind::PoolEvent));
    budget.limit_rate_limit_recovery(8_000);
    let phase_end = Instant::now() + Duration::from_secs(4);
    let limits = budget
        .check_admission_wait(false)
        .unwrap()
        .bound_recovery(Some(phase_end));
    assert_eq!(limits.deadline(), Some(phase_end));

    tokio::time::advance(Duration::from_secs(4)).await;
    assert!(!limits.recovery_open_at(Instant::now()));
    assert!(budget.can_dispatch());
    assert!(budget.check_admission_wait(false).is_some());
    assert_eq!(budget.admission_stop_reason(), None);
}

#[test]
fn shared_request_budget_cannot_restart_after_unknown_or_commit() {
    for observation in [
        ExecutionObservation::unknown(),
        ExecutionObservation::accepted(),
        ExecutionObservation::committed(),
    ] {
        let budget = SharedRequestBudget::for_incoming_request(8);
        let fallback = budget.clone();
        assert!(budget.start_dispatch().is_some());
        budget.with_budget(|budget| budget.observe_execution(observation));
        fallback.with_budget(|budget| budget.observe_execution(ExecutionObservation::not_sent()));
        assert!(!fallback.can_dispatch());
        assert_eq!(fallback.start_dispatch(), None);
        fallback.configure_retry_window(30_000, true);
        assert_eq!(fallback.start_dispatch(), None);
        assert_eq!(fallback.start_wire_attempt(), None);
        assert_eq!(fallback.dispatches(), 1);
    }
}

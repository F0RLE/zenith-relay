use super::*;

const MINUTE: u64 = 60_000;
const NOW: u64 = 100 * MINUTE;

fn quota(remaining: u16) -> QuotaSnapshot {
    let mut primary = reset_window(QuotaWindowKind::Primary, NOW + 60 * MINUTE, NOW);
    primary.available_basis_points = Some(remaining);
    QuotaSnapshot {
        primary: Some(primary),
        updated_at_ms: Some(NOW),
        ..Default::default()
    }
}

fn reader(quota: &QuotaSnapshot, age: u64, capped: bool) -> RefreshCoordinator {
    let mut owner = coordinator();
    let identity = identity(1);
    owner.register(identity.clone(), RefreshKind::Quota, 0, false, true);
    let key = RefreshKey {
        identity,
        kind: RefreshKind::Quota,
    };
    let schedule = QuotaReaderSchedule::new("test", quota, capped, NOW + age);
    owner
        .entries
        .get_mut(&key)
        .unwrap()
        .configure_reader(Some(schedule), true, 0);
    owner
}

#[test]
fn saved_quota_uses_oldest_window_and_never_becomes_a_new_observation() {
    let mut saved = quota(8_000);
    let mut weekly = reset_window(QuotaWindowKind::Secondary, NOW + 90 * MINUTE, NOW - MINUTE);
    weekly.available_basis_points = Some(6_000);
    saved.secondary = Some(weekly);
    let mut owner = reader(&saved, 3 * MINUTE, false);
    let id = identity(1);
    assert_eq!(owner.next_wake(), Some(11 * MINUTE));
    assert_eq!(
        owner.freshness(&id, RefreshKind::Quota, 0),
        RefreshFreshness::Unknown
    );
    owner.set_active(&id, true, 0);
    assert_eq!(owner.next_wake(), Some(6 * MINUTE));
    assert!(!owner.note_reader_demand(&id, MINUTE - 1));
    assert!(owner.note_reader_demand(&id, MINUTE));
    let job = owner.claim_due(MINUTE).unwrap();
    assert!(!owner.note_reader_demand(&id, MINUTE + 1));
    owner.complete(&job, RefreshOutcome::Success, MINUTE);
    assert_eq!(
        owner.next_wake(),
        Some(periodic_due(&id, RefreshKind::Quota, 11 * MINUTE))
    );
    assert!(!owner.note_reader_demand(&id, 6 * MINUTE - 1));
    assert!(owner.note_reader_demand(&id, 6 * MINUTE));
    assert!(!owner.note_reader_demand(&id, 6 * MINUTE));
    assert!(owner.claim_due(6 * MINUTE).is_some());
}

#[test]
fn last_percent_and_caps_are_checked_in_five_minutes_or_at_an_earlier_reset() {
    for (left, cap) in [(1, false), (100, false), (9_000, true)] {
        let mut saved = quota(left);
        assert_eq!(reader(&saved, 0, cap).next_wake(), Some(5 * MINUTE));
        assert_eq!(reader(&saved, MINUTE, cap).next_wake(), Some(4 * MINUTE));
        saved.primary.as_mut().unwrap().reset_at_ms = Some(NOW + MINUTE);
        let earlier = quota_reset_delay("test", &saved, NOW);
        assert_eq!(reader(&saved, 0, cap).next_wake(), earlier);
    }
}

#[test]
fn idle_reserves_above_one_percent_accelerate_only_when_active() {
    for (left, active_minutes) in [(0, 10), (101, 1), (2_499, 1), (2_500, 10), (10_000, 10)] {
        let mut owner = reader(&quota(left), 0, false);
        assert_eq!(owner.next_wake(), Some(15 * MINUTE));
        owner.set_active(&identity(1), true, MINUTE);
        assert_eq!(owner.next_wake(), Some(active_minutes * MINUTE));
    }
}

#[test]
fn passive_low_quota_respects_activity_ordering_and_recovery() {
    let mut owner = coordinator();
    let id = identity(1);
    owner.register(id.clone(), RefreshKind::Quota, 0, false, false);
    assert!(owner.observe_passive_remaining(&id, 0, 0, NOW, Some(2499)));
    assert_eq!(owner.next_wake(), Some(15 * MINUTE));
    owner.set_active(&id, true, 1);
    assert_eq!(owner.next_wake(), Some(MINUTE));
    assert!(!owner.observe_passive_remaining(&id, 2, 0, NOW, Some(5000)));
    assert_eq!(owner.next_wake(), Some(MINUTE));
    assert!(owner.observe_passive_remaining(&id, 3, 0, NOW + 3, Some(2500)));
    assert_eq!(owner.next_wake(), Some(3 + 5 * MINUTE));
}

#[test]
fn activation_during_a_manual_read_does_not_replay_an_older_low_window() {
    let mut owner = reader(&quota(100), 0, false);
    let id = identity(1);
    let kind = RefreshKind::Quota;
    let key = RefreshKey {
        identity: id.clone(),
        kind,
    };
    let now = 4 * MINUTE;
    owner.request_now(&id, kind, now);
    let job = owner.claim_due(now).unwrap();
    owner.set_active(&id, true, now);
    let saved = QuotaReaderSchedule::new("test", &quota(9_000), false, NOW);
    owner
        .entries
        .get_mut(&key)
        .unwrap()
        .reader_observed(saved, now);
    owner.complete(&job, RefreshOutcome::Success, now);
    let next = periodic_due(&id, kind, now + 10 * MINUTE);
    assert_eq!(owner.next_wake(), Some(next));

    let now = next;
    let job = owner.claim_due(now).unwrap();
    let low = QuotaReaderSchedule::new("test", &quota(500), false, NOW);
    owner
        .entries
        .get_mut(&key)
        .unwrap()
        .reader_observed(low, now);
    owner.complete(&job, RefreshOutcome::Success, now);
    assert_eq!(
        owner.next_wake(),
        Some(periodic_due(&id, kind, now + MINUTE))
    );
}

#[test]
fn startup_spreads_missing_stale_or_invalid_reads_but_keeps_due_resets() {
    let mut failed = quota(100);
    failed.error = Some(crate::quota::QuotaErrorState::new("quota_timeout", NOW));
    let mut future = quota(9_000);
    future.primary.as_mut().unwrap().observed_at_ms = NOW + 1;
    for (saved, age) in [
        (QuotaSnapshot::default(), 0),
        (quota(8_000), 16 * MINUTE),
        (future, 0),
        (failed, 0),
    ] {
        let due = reader(&saved, age, false).next_wake().unwrap();
        assert!((1..30_000).contains(&due));
        assert_eq!(reader(&saved, age, false).next_wake(), Some(due));
    }
    let mut saved = quota(0);
    saved.primary.as_mut().unwrap().reset_at_ms = Some(NOW + MINUTE);
    assert_eq!(reader(&saved, 2 * MINUTE, false).next_wake(), Some(0));
}

#[test]
fn failures_back_off_without_blocking_manual_checks_or_bypassing_provider_floor() {
    let mut owner = reader(&quota(9_000), 0, false);
    let id = identity(1);
    let kind = RefreshKind::Quota;
    let mut now = 15 * MINUTE;
    for minutes in [5, 15, 30, 60, 60] {
        let job = owner.claim_due(now).unwrap();
        owner.complete(&job, RefreshOutcome::retry_after(now, None), now);
        owner.mark_dirty(&id, kind, now);
        assert!(!owner.note_reader_demand(&id, now + MINUTE));
        now += minutes * MINUTE;
        assert_eq!(owner.next_wake(), Some(now));
        assert_eq!(owner.next_due(&id, kind), Some(now));
    }
    let manual_at = now - 58 * MINUTE;
    owner.defer_until(&id, kind, manual_at);
    owner.request_now(&id, kind, manual_at - 1);
    assert!(owner.claim_due(manual_at - 1).is_none());
    let manual = owner.claim_due(manual_at).unwrap();
    assert!(manual.manual);
    owner.complete(&manual, RefreshOutcome::Success, manual_at);
    let next = periodic_due(&id, kind, manual_at + 15 * MINUTE);
    let job = owner.claim_due(next).unwrap();
    owner.complete(&job, RefreshOutcome::retry_after(next, None), next);
    assert_eq!(owner.next_wake(), Some(next + 5 * MINUTE));
    owner.defer_until(&id, kind, next + 90 * MINUTE);
    assert_eq!(owner.next_wake(), Some(next + 90 * MINUTE));
}

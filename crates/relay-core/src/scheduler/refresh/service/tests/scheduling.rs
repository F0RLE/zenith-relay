use super::*;
use crate::scheduler::refresh::staggered_due;

#[tokio::test(start_paused = true)]
async fn refusal_only_checks_linked_automatic_quota_and_respects_backoff() {
    let service = RefreshService::new(RefreshLimits::default()).unwrap();
    let kind = RefreshKind::Quota;
    let id = |name: &str| RefreshIdentity::new(name, 1, 1);
    for name in ["selected", "excel", "codex", "disabled", "other"] {
        for resource in [kind, RefreshKind::Models] {
            let mut entry = registration(1, name != "disabled");
            entry.identity = id(name);
            entry.kind = resource;
            service
                .register(entry, |_| {
                    Box::pin(async {
                        RefreshResult {
                            refresh_value: (),
                            outcome: RefreshOutcome::Success,
                        }
                    })
                })
                .unwrap();
        }
    }
    service.set_activity_groups([vec![
        "selected".into(),
        "excel".into(),
        "codex".into(),
        "disabled".into(),
    ]]);
    service.respect_retry_after(&id("codex"), kind, 30_000);
    service.check_linked_quota("selected");
    let job = {
        let mut state = service.state.lock().unwrap();
        let coordinator = &mut state.coordinator;
        assert_eq!(coordinator.next_due(&id("codex"), kind), Some(30_000));
        let job = coordinator.claim_due(0).unwrap();
        assert_eq!(job.identity, id("excel"));
        assert_eq!(job.kind, kind);
        assert!(coordinator.claim_due(10_000).is_none());
        job
    };
    service.check_linked_quota("selected");
    {
        let mut state = service.state.lock().unwrap();
        let entry = state
            .coordinator
            .entries
            .values()
            .find(|e| e.in_flight == Some(job.id))
            .unwrap();
        assert!(entry.reschedule_due_ms.is_none());
        state
            .coordinator
            .complete(&job, RefreshOutcome::retry_after(0, None), 0);
    }
    service.check_linked_quota("selected");
    {
        let state = service.state.lock().unwrap();
        assert_eq!(state.coordinator.next_due(&id("excel"), kind), Some(60_000));
    }
    service.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn only_linked_traffic_accelerates_an_older_reader_without_duplicate_reads() {
    use crate::{quota::QuotaSnapshot, scheduler::refresh::QuotaReaderSchedule};
    let service = RefreshService::new(RefreshLimits::default()).unwrap();
    let mut registration = registration(1, true);
    registration.due_now = true;
    let id = registration.identity.clone();
    let quota = QuotaSnapshot {
        updated_at_ms: Some(1),
        limit_reached: true,
        ..Default::default()
    };
    let schedule = QuotaReaderSchedule::new("reader", &quota, false, 360_001);
    let (sent, mut received) = mpsc::unbounded_channel();
    service
        .register_with_reader(registration, Some(schedule), move |_| {
            let sent = sent.clone();
            Box::pin(async move {
                sent.send(()).unwrap();
                RefreshResult {
                    refresh_value: (),
                    outcome: RefreshOutcome::Success,
                }
            })
        })
        .unwrap();
    let next = || {
        service
            .state
            .lock()
            .unwrap()
            .coordinator
            .next_due(&id, RefreshKind::Quota)
    };
    service.set_activity_groups([vec!["selected".into(), id.member_id.clone()]]);
    service.set_member_active("elsewhere");
    assert_eq!(next(), Some(540_000));
    service.set_member_active("selected");
    assert_eq!(next(), Some(0));
    for _ in 0..20 {
        service.set_member_active("selected");
    }
    service.request(&id, RefreshKind::Quota).await.unwrap();
    received.try_recv().unwrap();
    assert!(received.try_recv().is_err());
    let periodic = staggered_due(&id, RefreshKind::Quota, 600_000, false);
    assert_eq!(next(), Some(periodic));
    service.set_member_active("selected");
    assert_eq!(next(), Some(periodic));
    service.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn reset_event_accelerates_quota_without_changing_activity_or_models() {
    let service = RefreshService::new(RefreshLimits::default()).unwrap();
    let identity = registration(1, true).identity;
    for kind in [RefreshKind::Quota, RefreshKind::Models] {
        let mut refresh_registration = registration(1, true);
        refresh_registration.kind = kind;
        service
            .register(refresh_registration, |_| {
                Box::pin(async {
                    RefreshResult {
                        refresh_value: (),
                        outcome: RefreshOutcome::Success,
                    }
                })
            })
            .unwrap();
        service.request(&identity, kind).await.unwrap();
    }
    let due_before = service
        .state
        .lock()
        .unwrap()
        .coordinator
        .next_due(&identity, RefreshKind::Models);
    assert!(service.schedule_after(&identity, RefreshKind::Quota, 5_000));
    {
        let state = service.state.lock().unwrap();
        assert_eq!(
            state.coordinator.next_due(&identity, RefreshKind::Quota),
            Some(service.now_ms() + 5_000)
        );
        assert_eq!(
            state.coordinator.next_due(&identity, RefreshKind::Models),
            due_before
        );
        assert!(
            state
                .coordinator
                .entries
                .values()
                .all(|refresh_entry| !refresh_entry.active)
        );
    }
    service.respect_retry_after(&identity, RefreshKind::Quota, 60_000);
    assert!(service.schedule_after(&identity, RefreshKind::Quota, 0));
    assert_eq!(
        service
            .state
            .lock()
            .unwrap()
            .coordinator
            .next_due(&identity, RefreshKind::Quota),
        Some(service.now_ms() + 60_000)
    );
    service.shutdown().await;
}

#[tokio::test]
async fn repeated_activity_and_unregistered_members_do_not_wake_inventory_scans() {
    let service = RefreshService::new(RefreshLimits::default()).unwrap();
    service
        .register(registration(1, false), |_| {
            Box::pin(async {
                RefreshResult {
                    refresh_value: (),
                    outcome: RefreshOutcome::Success,
                }
            })
        })
        .unwrap();
    let mut changed = service.changed.subscribe();
    service.set_member_active("source:unregistered");
    assert!(!changed.has_changed().unwrap());
    service.set_member_active("account:test");
    assert!(changed.has_changed().unwrap());
    changed.borrow_and_update();
    service.set_member_active("account:test");
    assert!(!changed.has_changed().unwrap());
    service.set_active(&registration(1, false).identity, false);
    assert!(changed.has_changed().unwrap());
    service.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn becoming_eligible_schedules_once_without_resetting_every_reconciliation() {
    let service = RefreshService::new(RefreshLimits::default()).unwrap();
    let work = |_| {
        Box::pin(async {
            RefreshResult {
                refresh_value: (),
                outcome: RefreshOutcome::Success,
            }
        }) as BoxFuture<'static, RefreshResult<()>>
    };
    service.register(registration(1, false), work).unwrap();
    service
        .request(&registration(1, false).identity, RefreshKind::Quota)
        .await
        .unwrap();
    let mut activated = registration(1, true);
    activated.due_now = true;
    service.register(activated, work).unwrap();
    let identity = registration(1, true).identity;
    assert!(
        service
            .state
            .lock()
            .unwrap()
            .coordinator
            .next_due(&identity, RefreshKind::Quota)
            .is_some()
    );
    service
        .request(&identity, RefreshKind::Quota)
        .await
        .unwrap();
    let scheduled = service
        .state
        .lock()
        .unwrap()
        .coordinator
        .next_due(&identity, RefreshKind::Quota);
    let mut unchanged = registration(1, true);
    unchanged.due_now = true;
    service.register(unchanged, work).unwrap();
    assert_eq!(
        service
            .state
            .lock()
            .unwrap()
            .coordinator
            .next_due(&identity, RefreshKind::Quota),
        scheduled
    );
    service.shutdown().await;
}

#[tokio::test]
async fn traffic_activates_only_linked_registered_readers_and_detach_removes_the_link() {
    let service = RefreshService::new(RefreshLimits::default()).unwrap();
    let members = [
        "account:siwc",
        "account:codex",
        "account:bps",
        "account:unrelated",
    ];
    for member in members {
        let mut entry = registration(1, false);
        entry.identity.member_id = member.into();
        service
            .register(entry, |_| {
                Box::pin(async {
                    RefreshResult {
                        refresh_value: (),
                        outcome: RefreshOutcome::Success,
                    }
                })
            })
            .unwrap();
    }
    service.set_activity_groups([vec![
        members[0].into(),
        members[1].into(),
        members[2].into(),
        "account:missing".into(),
    ]]);
    service.set_member_active(members[0]);
    {
        let state = service.state.lock().unwrap();
        assert_eq!(state.entries.len(), 4);
        assert!(Arc::ptr_eq(
            &state.activity_groups[members[0]],
            &state.activity_groups[members[1]],
        ));
        for (key, entry) in &state.coordinator.entries {
            assert_eq!(entry.active, key.identity.member_id != members[3]);
            assert!(!entry.automatic);
        }
    }
    let mut changed = service.changed.subscribe();
    service.set_member_active(members[0]);
    assert!(!changed.has_changed().unwrap());
    service.set_activity_groups([]);
    for member in members {
        service.set_active(&RefreshIdentity::new(member, 1, 1), false);
    }
    changed.borrow_and_update();
    service.set_member_active(members[0]);
    {
        let state = service.state.lock().unwrap();
        for (key, entry) in &state.coordinator.entries {
            assert_eq!(entry.active, key.identity.member_id == members[0]);
        }
    }
    service.shutdown().await;
}

#[tokio::test]
async fn retiring_member_unblocks_waiters_but_retains_running_traffic_capacity() {
    let service = RefreshService::new(RefreshLimits {
        concurrent: 1,
        per_origin: 1,
        reserved_auth: 0,
        start_spacing_ms: 0,
        origin_spacing_ms: 0,
        ..RefreshLimits::default()
    })
    .unwrap();
    let release = Arc::new(Notify::new());
    let (started, mut starts) = mpsc::unbounded_channel();
    let unblock = release.clone();
    service
        .register(registration(1, false), move |_| {
            let (release, started) = (unblock.clone(), started.clone());
            Box::pin(async move {
                started.send(()).unwrap();
                release.notified().await;
                RefreshResult {
                    refresh_value: 1,
                    outcome: RefreshOutcome::Success,
                }
            })
        })
        .unwrap();
    let caller_service = service.clone();
    let caller = tokio::spawn(async move {
        caller_service
            .request(&registration(1, false).identity, RefreshKind::Quota)
            .await
    });
    starts.recv().await.unwrap();
    assert!(service.remove_member("account:test"));
    assert_eq!(caller.await.unwrap(), Err(RefreshWaitError::Stale));
    assert_eq!(service.state.lock().unwrap().coordinator.pending_jobs(), 1);
    service
        .register(registration(2, true), |_| {
            Box::pin(async {
                RefreshResult {
                    refresh_value: 2,
                    outcome: RefreshOutcome::Success,
                }
            })
        })
        .unwrap();
    assert!(service.schedule_after(&registration(2, true).identity, RefreshKind::Quota, 0));
    assert_eq!(service.state.lock().unwrap().coordinator.next_wake(), None);
    release.notify_one();
    assert_eq!(
        *service
            .request(&registration(2, true).identity, RefreshKind::Quota)
            .await
            .unwrap(),
        2
    );
    service.shutdown().await;
}

#[tokio::test]
async fn completion_notification_observes_released_single_flight() {
    let service = RefreshService::new(RefreshLimits::default()).unwrap();
    let identity = registration(1, false).identity;
    let mut progress = service.progress();
    let release = Arc::new(Notify::new());
    let unblock = release.clone();
    service
        .register(registration(1, false), move |_| {
            let release = unblock.clone();
            Box::pin(async move {
                release.notified().await;
                RefreshResult {
                    refresh_value: (),
                    outcome: RefreshOutcome::Success,
                }
            })
        })
        .unwrap();
    let caller_service = service.clone();
    let caller = tokio::spawn(async move {
        caller_service
            .request(&registration(1, false).identity, RefreshKind::Quota)
            .await
    });
    progress.changed().await.unwrap();
    assert!(service.in_flight(&identity, RefreshKind::Quota));
    release.notify_one();
    caller.await.unwrap().unwrap();
    progress.changed().await.unwrap();
    assert!(!service.in_flight(&identity, RefreshKind::Quota));
    service.shutdown().await;
}

#[tokio::test]
async fn a_hundred_manual_callers_join_and_canceling_the_first_keeps_shared_work() {
    let service = RefreshService::new(RefreshLimits::default()).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let release = Arc::new(Notify::new());
    let (started, mut requests) = mpsc::unbounded_channel();
    let (observed, unblock) = (calls.clone(), release.clone());
    service
        .register(registration(1, false), move |_| {
            let (calls, release, started) = (observed.clone(), unblock.clone(), started.clone());
            Box::pin(async move {
                calls.fetch_add(1, Ordering::SeqCst);
                started.send(()).unwrap();
                release.notified().await;
                RefreshResult {
                    refresh_value: 42,
                    outcome: RefreshOutcome::Success,
                }
            })
        })
        .unwrap();
    let mut tasks = Vec::new();
    for _ in 0..100 {
        let service = service.clone();
        tasks.push(tokio::spawn(async move {
            service
                .request(&registration(1, false).identity, RefreshKind::Quota)
                .await
        }));
    }
    requests.recv().await.unwrap();
    // Wait for subscriptions, not a guessed number of executor yields.
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let joined = service
                .state
                .lock()
                .unwrap()
                .entries
                .values()
                .filter_map(|refresh_entry| refresh_entry.completion_sender.as_ref())
                .map(watch::Sender::receiver_count)
                .sum::<usize>();
            if joined == 100 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    tasks.remove(0).abort();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    release.notify_one();
    for task in tasks {
        assert_eq!(*task.await.unwrap().unwrap(), 42);
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    service.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn retry_hint_survives_manual_requests_and_wall_clock_is_not_used() {
    let service = RefreshService::new(RefreshLimits::default()).unwrap();
    let (started, mut requests) = mpsc::unbounded_channel();
    let clock = Arc::downgrade(&service);
    service
        .register(registration(1, false), move |_| {
            let (started, clock) = (started.clone(), clock.clone());
            Box::pin(async move {
                let now = clock.upgrade().unwrap().now_ms();
                started.send(now).unwrap();
                RefreshResult {
                    refresh_value: 1,
                    outcome: RefreshOutcome::FailedRetryAt(now + 60_000),
                }
            })
        })
        .unwrap();
    service
        .request(&registration(1, false).identity, RefreshKind::Quota)
        .await
        .unwrap();
    assert_eq!(requests.recv().await, Some(0));
    let request_service = service.clone();
    let request = tokio::spawn(async move {
        request_service
            .request(&registration(1, false).identity, RefreshKind::Quota)
            .await
    });
    tokio::task::yield_now().await;
    tokio::time::advance(Duration::from_millis(59_999)).await;
    tokio::task::yield_now().await;
    assert!(requests.try_recv().is_err());
    tokio::time::advance(Duration::from_millis(1)).await;
    assert_eq!(requests.recv().await, Some(60_000));
    request.await.unwrap().unwrap();
    service.shutdown().await;
}

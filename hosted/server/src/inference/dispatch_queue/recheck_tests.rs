use super::*;

fn released(q: &DispatchQueue) -> Vec<Uuid> {
    q.state
        .lock()
        .unwrap()
        .waiters
        .iter()
        .filter(|entry| entry.retry_at.is_none())
        .map(|entry| entry.id)
        .collect()
}

fn sources(ids: &[u128]) -> impl ExactSizeIterator<Item = Resource> {
    ids.iter().map(|&id| Resource::Source(Uuid::from_u128(id)))
}

#[tokio::test(start_paused = true)]
async fn resizing_keeps_the_first_deadline_and_bounds_pending_bytes_before_sql() {
    let q = DispatchQueue::default();
    let space = Uuid::nil();
    let limits = crate::config::TextRequestLimits {
        max_queue_requests: Some(2),
        max_queue_memory_mb: Some(1),
        max_queue_wait_seconds: Some(3),
        ..Default::default()
    };
    q.resize(Budget::for_window(limits, 100, Some(8192)));
    let start = Instant::now();
    let ticket = q.prepare_input(space, 1 << 20).unwrap();
    assert!(matches!(q.preflight(), Err(Refusal::QueueBytes)));
    assert!(matches!(
        q.prepare_input(Uuid::new_v4(), 1),
        Err(Refusal::QueueBytes)
    ));
    tokio::time::advance(Duration::from_secs(1)).await;
    let waiter = ticket.register(space, space).unwrap();
    let second = q.prepare_input(Uuid::new_v4(), 0).unwrap();
    assert!(matches!(q.preflight(), Err(Refusal::Queue)));
    assert!(matches!(q.prepare_input(space, 0), Err(Refusal::Queue)));
    q.resize(Budget::fixture());
    let turn = waiter.turn().await.unwrap();
    assert_eq!(turn.deadline(), start + Duration::from_secs(3));
    turn.park();
    tokio::time::advance(Duration::from_secs(2)).await;
    assert!(waiter.turn().await.is_none());
    drop((waiter, second));
    assert!(q.preflight().is_ok());
    assert!(q.state.lock().unwrap().workspace_bytes.is_empty());
    assert_eq!(q.retained(), Some((0, 0)));
}

#[tokio::test(start_paused = true)]
async fn forecast_needs_real_claims_and_never_blocks_an_independent_turn() {
    let q = DispatchQueue::default();
    let space = Uuid::nil();
    let class = Some(("responses", "model", false));
    let held: Vec<_> = (0..10)
        .map(|n| {
            q.prepare(space, 1, class)
                .unwrap()
                .register(Uuid::from_u128(n), space)
                .unwrap()
        })
        .collect();
    for waiter in &held[..4] {
        waiter.turn().await.unwrap().claimed();
        tokio::time::advance(Duration::from_secs(5)).await;
    }
    for waiter in &held[4..] {
        waiter.turn().await.unwrap().park();
    }
    assert!(matches!(q.prepare(space, 1, class), Err(Refusal::Forecast)));
    // A second workspace can have its own fast supply for this model. Even
    // a full burst must not inherit the first workspace's slow claim rate.
    let other = Uuid::from_u128(42);
    let mut independent = Vec::new();
    for n in 10..16 {
        let waiter = q
            .prepare(other, 1, class)
            .unwrap()
            .register(Uuid::from_u128(n), other)
            .unwrap();
        waiter.turn().await.unwrap().park();
        independent.push(waiter);
    }
    assert!(q.prepare(other, 1, class).is_ok());
    assert!(
        q.prepare(space, 1, Some(("responses", "other", false)))
            .is_ok()
    );
    assert!(q.prepare(space, 1, None).is_ok());
    drop(held);
    assert!(q.state.lock().unwrap().cadence.is_empty());
    assert!(q.prepare(space, 1, class).is_ok());
}

#[tokio::test(start_paused = true)]
async fn pending_sql_reservations_bound_the_queue_without_blocking_scheduling() {
    let q = DispatchQueue::default();
    let space = Uuid::nil();
    let mut tickets: Vec<_> = (0..Budget::fixture().requests)
        .map(|_| q.prepare_input(space, 1).unwrap())
        .collect();
    assert!(matches!(q.prepare_input(space, 1), Err(Refusal::Queue)));
    let waiter = tickets.pop().unwrap().register(space, space).unwrap();
    assert!(matches!(q.prepare_input(space, 1), Err(Refusal::Queue)));
    let now = Instant::now();
    waiter.turn().await.unwrap().claimed();
    assert_eq!(now, Instant::now());
    let last = q.prepare_input(space, 1).unwrap();
    assert!(matches!(q.prepare_input(space, 1), Err(Refusal::Queue)));
    drop(last);
    drop(tickets);
    assert_eq!(q.state.lock().unwrap().preparing, 0);
}

#[test]
fn cancelled_and_mismatched_reservations_release_only_their_own_bytes() {
    let q = DispatchQueue::default();
    let [a, b, c] = [1, 2, 3].map(Uuid::from_u128);
    let one = q.prepare_input(a, MAX_SPACE_BYTES / 2).unwrap();
    let two = q.prepare_input(a, MAX_SPACE_BYTES / 2).unwrap();
    let waiter = q.register_input(b, b, MAX_SPACE_BYTES).unwrap();
    assert_eq!(q.retained(), Some((1, 100)));
    assert!(matches!(
        q.prepare_input(a, 1),
        Err(Refusal::WorkspaceBytes)
    ));
    assert!(matches!(q.prepare_input(c, 1), Err(Refusal::QueueBytes)));
    drop(one);
    assert_eq!(q.retained(), Some((1, 75)));
    assert!(matches!(two.register(a, c), Err(Refusal::Registration)));
    assert_eq!(q.retained(), Some((1, 50)));
    assert!(matches!(
        q.register_input(b, a, MAX_SPACE_BYTES),
        Err(Refusal::Registration)
    ));
    drop(waiter);
    assert_eq!(q.retained(), Some((0, 0)));
}

async fn quoted<'a>(waiter: &'a Waiter<'_>, start: i64, ids: &[u128]) -> Turn<'a> {
    let mut turn = waiter.turn().await.unwrap();
    turn.resources(sources(ids));
    turn.quoted(start, Some(1_000), false);
    turn
}

async fn select<'a>(waiter: &'a Waiter<'_>, start: i64, ids: &[u128]) -> Option<Turn<'a>> {
    quoted(waiter, start, ids).await.selecting(sources(ids))
}

#[tokio::test(start_paused = true)]
async fn release_uses_database_rank_not_registration_order_across_workspaces() {
    let q = DispatchQueue::default();
    let [b, c, a] = [2, 3, 1].map(|n| q.register(Uuid::from_u128(n), Uuid::from_u128(n)).unwrap());
    let start = Instant::now();
    for (waiter, arrival) in [(&b, 2), (&c, 3), (&a, 1)] {
        quoted(waiter, arrival, &[7, 8]).await.park();
    }
    q.capacity_changed();
    assert_eq!(released(&q), [b.id, a.id]);
    let _a_turn = a.turn().await.unwrap();
    let b_turn = b.turn().await.unwrap();
    drop(b_turn);
    assert_eq!(Instant::now(), start);
}

#[tokio::test(start_paused = true)]
async fn each_local_close_advances_one_ranked_head_per_roster_and_consumes_only_its_echo() {
    let q = DispatchQueue::default();
    let [b, c, a, independent] =
        [2, 3, 1, 4].map(|n| q.register(Uuid::from_u128(n), Uuid::from_u128(n)).unwrap());
    for (waiter, arrival) in [(&b, 2), (&c, 3), (&a, 1)] {
        quoted(waiter, arrival, &[7, 8]).await.park();
    }
    quoted(&independent, 4, &[8, 9]).await.park();
    let start = Instant::now();
    q.reconciled(51);
    assert_eq!(released(&q), [a.id, independent.id]);
    let head = a.turn().await.unwrap();
    assert!(!q.local_echo(52), "a peer can release a different slot");
    assert!(q.local_echo(51));
    assert!(!q.local_echo(51));
    q.reconciled(51);
    assert_eq!(released(&q), [b.id, a.id, independent.id]);
    let _second = b.turn().await.unwrap();
    assert_eq!(Instant::now(), start);
    head.claimed();
    tokio::time::advance(SIGNAL_INTERVAL).await;
    assert!(
        !q.local_echo(51),
        "a missing echo cannot suppress later hints"
    );
}

#[tokio::test(start_paused = true)]
async fn a_single_ready_route_cannot_jump_a_refresh_of_the_same_full_roster() {
    let q = DispatchQueue::default();
    let [a, b, other] =
        [1, 2, 3].map(|n| q.register(Uuid::from_u128(n), Uuid::from_u128(n)).unwrap());
    quoted(&a, 1, &[7, 8]).await.park();
    q.reconciled(51);
    let mut leader = a.turn().await.unwrap();
    let start = Instant::now();
    assert!(
        quoted(&b, 2, &[8, 7])
            .await
            .selecting(sources(&[7]))
            .is_none()
    );
    let _overlap = quoted(&other, 3, &[7, 9])
        .await
        .selecting(sources(&[7]))
        .unwrap();
    leader.resources(sources(&[7, 8]));
    leader.quoted(1, Some(1_000), false);
    leader.selecting(sources(&[7])).unwrap().park_busy();
    let _next = b.turn().await.unwrap();
    assert_eq!(Instant::now(), start);
}

#[tokio::test(start_paused = true)]
async fn earlier_arrival_never_suppresses_a_workspace_ahead_after_last_claim() {
    let q = DispatchQueue::default();
    let [a1, a2, b] = [(1, 1), (2, 1), (3, 2)].map(|(id, space)| {
        q.register(Uuid::from_u128(id), Uuid::from_u128(space))
            .unwrap()
    });
    let start = Instant::now();
    let first = a1.turn().await.unwrap();
    let mut peer = b.turn().await.unwrap();
    first.claimed();
    let mut next = a2.turn().await.unwrap();
    next.ranked_quote(2, 4, None, false);
    let _next = next.selecting(sources(&[7, 8])).unwrap();
    peer.ranked_quote(3, 3, None, false);
    let _peer = peer.selecting(sources(&[7, 8])).unwrap();
    assert_eq!(Instant::now(), start);
}

#[tokio::test(start_paused = true)]
async fn failed_locked_claim_hands_off_once_without_a_release_or_poll_loop() {
    let q = DispatchQueue::default();
    let [a, b, c] = [1, 2, 3].map(|n| q.register(Uuid::from_u128(n), Uuid::from_u128(n)).unwrap());
    let start = Instant::now();
    let leader = select(&a, 1, &[7, 8]).await.unwrap();
    assert!(select(&b, 3, &[7, 8]).await.is_none());
    assert!(select(&c, 2, &[7, 8]).await.is_none());
    leader.park_busy();
    assert_eq!(released(&q), [c.id]);
    quoted(&c, 2, &[7, 8]).await.park();
    assert!(released(&q).is_empty());
    assert_eq!(Instant::now(), start);
}

#[tokio::test(start_paused = true)]
async fn first_quote_does_not_steal_the_sole_ready_slot_from_a_refreshing_head() {
    let q = DispatchQueue::default();
    let [head, new, peer, other] =
        [1, 2, 3, 4].map(|n| q.register(Uuid::from_u128(n), Uuid::from_u128(n)).unwrap());
    let start = Instant::now();
    quoted(&head, 1, &[7]).await.park();
    q.capacity_changed();
    let mut refresh = head.turn().await.unwrap();
    assert!(select(&new, 2, &[7]).await.is_none());
    refresh.resources(sources(&[7]));
    refresh.quoted(1, Some(1_000), false);
    let leader = refresh.selecting(sources(&[7])).unwrap();
    // The other supplier in the competing quote is occupied, not ready.
    assert!(
        quoted(&peer, 3, &[7, 8])
            .await
            .selecting(sources(&[7]))
            .is_none()
    );
    let _independent = select(&other, 4, &[8]).await.unwrap();
    leader.park_busy();
    assert_eq!(released(&q), [new.id, other.id]);
    drop(select(&new, 2, &[7]).await.unwrap());
    let _next = select(&peer, 3, &[7]).await.unwrap();
    assert_eq!(Instant::now(), start);
}

#[tokio::test(start_paused = true)]
async fn a_released_head_gets_one_interval_to_refresh_before_an_identical_newcomer() {
    let q = DispatchQueue::default();
    let [a, b, c] = [1, 2, 3].map(|n| q.register(Uuid::from_u128(n), Uuid::from_u128(n)).unwrap());
    let pair = [7, 8];
    quoted(&a, 1, &pair).await.park();
    q.capacity_changed();
    let refresh = a.turn().await.unwrap();
    assert!(select(&b, 2, &pair).await.is_none());
    let _independent = select(&c, 3, &[7, 9]).await.unwrap();
    let start = Instant::now();
    let _retry = select(&b, 2, &pair).await.unwrap();
    assert_eq!(start.elapsed(), RECHECK);
    drop(refresh);
}

#[tokio::test(start_paused = true)]
async fn resume_time_survives_rechecks_without_counting_sql_as_queue_time() {
    let q = DispatchQueue::default();
    let a = q.register(Uuid::nil(), Uuid::nil()).unwrap();
    let mut first = a.turn().await.unwrap();
    let deadline = first.deadline();
    tokio::time::advance(Duration::from_millis(21)).await;
    first.resumed();
    tokio::time::advance(Duration::from_millis(15)).await;
    first.park();
    let mut second = a.turn().await.unwrap();
    tokio::time::advance(Duration::from_millis(7)).await;
    second.resumed();
    assert_eq!(second.waited, RECHECK + Duration::from_millis(28));
    assert_eq!(second.deadline(), deadline);
}

#[tokio::test(start_paused = true)]
async fn handoff_advances_one_matching_quote_on_claim_and_on_cancellation() {
    let q = DispatchQueue::default();
    let [a, b, c, d] =
        [1, 2, 3, 4].map(|n| q.register(Uuid::from_u128(n), Uuid::from_u128(n)).unwrap());
    let pair = [7, 8];
    let started = Instant::now();
    let first = select(&a, 1, &pair).await.unwrap();
    for w in [&b, &c] {
        assert!(select(w, 2, &[8, 7, 8]).await.is_none());
    }
    quoted(&d, 3, &pair).await.park();
    assert_eq!(released(&q), [a.id]);
    assert!(!q.unstarted_released(&Resource::Source(Uuid::from_u128(7))));
    first.claimed();
    assert_eq!(released(&q), [b.id]);
    let second = select(&b, 2, &pair).await.unwrap();
    drop(second);
    assert_eq!(released(&q), [c.id]);
    quoted(&c, 2, &pair).await.park();
    assert!(released(&q).is_empty());
    assert_eq!(Instant::now(), started, "no timer needed for handoffs");
}

#[tokio::test(start_paused = true)]
async fn handoff_never_delays_earlier_or_independent_selection() {
    let q = DispatchQueue::default();
    let [a, b, c, d, e, f] =
        [1, 2, 3, 4, 5, 6].map(|n| q.register(Uuid::from_u128(n), Uuid::from_u128(n)).unwrap());
    let started = Instant::now();
    let pair = [8, 9];
    let _first = select(&a, 2, &pair).await.unwrap();
    let _older = select(&b, 1, &pair).await.unwrap();
    let _overlap = select(&c, 3, &[9, 10]).await.unwrap();
    let _one = select(&d, 4, &[8, 8]).await.unwrap();
    let slots = || {
        [
            Resource::Account(Uuid::nil(), 2),
            Resource::Source(Uuid::nil()),
        ]
        .into_iter()
    };
    let _multi = quoted(&e, 5, &pair).await.selecting(slots()).unwrap();
    let _concurrent = quoted(&f, 6, &pair).await.selecting(slots()).unwrap();
    assert_eq!(Instant::now(), started);
}

#[tokio::test(start_paused = true)]
async fn adaptive_sources_keep_parallel_claims_but_not_a_race_for_every_waiter() {
    let q = DispatchQueue::default();
    let [a, b, c, d, e] = [1, 2, 3, 4, 5].map(|id| {
        q.register(Uuid::from_u128(id), Uuid::from_u128(id))
            .unwrap()
    });
    let routes = || {
        [
            Resource::Api(Uuid::from_u128(7), 2),
            Resource::Api(Uuid::from_u128(8), 3),
            Resource::Api(Uuid::from_u128(7), 2),
        ]
        .into_iter()
    };
    let start = Instant::now();
    let first = quoted(&a, 1, &[7, 8]).await.selecting(routes()).unwrap();
    let _second = quoted(&b, 2, &[7, 8]).await.selecting(routes()).unwrap();
    let third = quoted(&c, 3, &[7, 8]).await.selecting(routes()).unwrap();
    assert!(quoted(&d, 4, &[7, 8]).await.selecting(routes()).is_none());
    assert!(quoted(&e, 5, &[7, 8]).await.selecting(routes()).is_none());
    first.claimed();
    assert_eq!(released(&q), [b.id, c.id, d.id]);
    let _next = quoted(&d, 4, &[7, 8]).await.selecting(routes()).unwrap();
    third.park_busy();
    let _last = quoted(&e, 5, &[7, 8]).await.selecting(routes()).unwrap();
    assert_eq!(Instant::now(), start);
}

#[tokio::test(start_paused = true)]
async fn a_busy_or_stalled_leader_cannot_spin_or_suppress_a_scheduled_recheck() {
    for busy in [true, false] {
        let q = DispatchQueue::default();
        let [a, b] = [1, 2].map(|n| q.register(Uuid::from_u128(n), Uuid::from_u128(n)).unwrap());
        let three = [7, 8, 9];
        let started = Instant::now();
        let first = select(&a, 1, &three).await.unwrap();
        assert!(select(&b, 2, &three).await.is_none());
        if busy {
            first.park();
            assert!(released(&q).is_empty());
            // A's next scheduled quote finds all routes occupied.
            quoted(&a, 1, &three).await.park();
        }
        let _next = select(&b, 2, &three).await.unwrap();
        assert_eq!(Instant::now() - started, RECHECK);
    }
}

#[tokio::test(start_paused = true)]
async fn speculative_release_wakes_one_local_miss_for_the_ready_resource_only() {
    let q = DispatchQueue::default();
    let [busy, other, first, second] =
        [1, 2, 3, 4].map(|n| q.register(Uuid::from_u128(n), Uuid::from_u128(n)).unwrap());
    let id = Uuid::from_u128(7);
    let pair = || [Resource::Source(id), Resource::Account(id, 2)].into_iter();
    let started = Instant::now();
    let mut turn = busy.turn().await.unwrap();
    turn.resources(pair());
    turn.park();
    for waiter in [&other, &first, &second] {
        let mut turn = waiter.turn().await.unwrap();
        turn.resources(pair());
        let ready = if waiter.id == other.id {
            Resource::Account(id, 2)
        } else {
            Resource::Source(id)
        };
        turn.park_local([ready].into_iter());
    }
    assert!(!q.unstarted_released(&Resource::Source(Uuid::nil())));
    assert!(q.unstarted_released(&Resource::Source(id)));
    assert_eq!(released(&q), [first.id]);
    // The new quote found the supplier busy. Discard the previous hint.
    let mut refresh = first.turn().await.unwrap();
    refresh.resources(pair());
    refresh.park();
    assert!(q.unstarted_released(&Resource::Source(id)));
    assert!(!q.unstarted_released(&Resource::Source(id)));
    assert_eq!(released(&q), [second.id]);
    assert!(q.unstarted_released(&Resource::Account(id, 2)));
    assert_eq!(released(&q), [other.id, second.id]);
    assert_eq!(Instant::now(), started);
}

#[tokio::test(start_paused = true)]
async fn two_shared_slots_do_not_wake_twenty_four_workspaces_on_each_release() {
    let q = DispatchQueue::default();
    let waiters: Vec<_> = (1..=24)
        .map(|n| q.register(Uuid::from_u128(n), Uuid::from_u128(n)).unwrap())
        .collect();
    let pair = |reversed| {
        let ids = if reversed { [8, 7] } else { [7, 8] };
        ids.into_iter()
            .map(|n| Resource::Source(Uuid::from_u128(n)))
    };
    let started = Instant::now();
    for (n, waiter) in waiters.iter().enumerate() {
        let mut turn = waiter.turn().await.unwrap();
        turn.resources(pair(n % 2 == 0));
        turn.quoted(n as i64, Some(1_000), false);
        turn.park();
    }
    assert_eq!(Instant::now(), started, "no first quote was delayed");
    q.capacity_changed();
    q.capacity_changed();
    assert_eq!(released(&q), [waiters[0].id, waiters[1].id]);
    let mut first = waiters[0].turn().await.unwrap();
    drop(waiters[1].turn().await.unwrap());
    assert_eq!(released(&q), [waiters[0].id, waiters[2].id]);
    first.resources(pair(false));
    first.park();
    waiters[2].turn().await.unwrap().claimed();
    assert!(released(&q).is_empty(), "a claim is not a release");
    // Without a signal every workspace still gets its own bounded recheck.
    let retry = waiters[3].turn().await.unwrap();
    assert_eq!(Instant::now() - started, RECHECK);
    drop(retry);
}

#[tokio::test(start_paused = true)]
async fn racing_release_respects_physical_aliases_and_independent_supply() {
    let q = DispatchQueue::default();
    let [a, b, c, d, e] = [1, 2, 3, 4, 5].map(|id| {
        q.register(Uuid::from_u128(id), Uuid::from_u128(id))
            .unwrap()
    });
    let physical = Uuid::from_u128(42);
    let account = || Resource::Account(physical, 2);
    for waiter in [&a, &b, &c] {
        let mut turn = waiter.turn().await.unwrap();
        turn.resources([account(), account()].into_iter());
        turn.park();
    }
    let mut other = d.turn().await.unwrap();
    other.resources([account(), Resource::Source(physical)].into_iter());
    other.park();
    let mut racing = e.turn().await.unwrap();
    q.capacity_changed();
    racing.resources([account()].into_iter());
    racing.park();
    assert_eq!(released(&q), [a.id, b.id, d.id]);
    // A changed quote replaces the old hint, even during a release.
    let mut next = a.turn().await.unwrap();
    q.capacity_changed();
    next.resources([Resource::Source(physical)].into_iter());
    next.park();
    q.capacity_changed();
    assert_eq!(released(&q), [a.id, b.id, c.id, d.id]);
}

#[tokio::test(start_paused = true)]
async fn only_waiters_for_the_same_sole_busy_resource_share_a_poll() {
    let q = DispatchQueue::default();
    let space = Uuid::from_u128(1);
    let waiters = [1, 2, 3, 4].map(|id| q.register(Uuid::from_u128(id), space).unwrap());
    let now = Instant::now();
    for (i, w) in waiters.iter().enumerate() {
        let mut turn = w.turn().await.unwrap();
        let resource = Uuid::from_u128(if i == 2 { 8 } else { 7 });
        turn.resources([Resource::Source(resource)].into_iter());
        // The last quote found resource 7 free. If its locked claim
        // races a competing claim, keep its normal recheck interval.
        turn.quoted(i as i64, Some(1_000), i != 3);
        turn.park();
    }
    let times: Vec<_> = q
        .state
        .lock()
        .unwrap()
        .waiters
        .iter()
        .map(|e| e.retry_at.unwrap() - now)
        .collect();
    assert_eq!(
        times,
        [RECHECK, Duration::from_millis(750), RECHECK, RECHECK]
    );
    q.capacity_changed();
    let woken: Vec<_> = q
        .state
        .lock()
        .unwrap()
        .waiters
        .iter()
        .map(|e| e.retry_at.is_none())
        .collect();
    assert_eq!(woken, [true, false, true, false]);
    drop(waiters);
}

#[tokio::test]
async fn release_wakes_database_head_even_if_handlers_arrived_out_of_order() {
    let q = DispatchQueue::default();
    let space = Uuid::from_u128(9);
    let [late, same, early] = [1, 3, 2].map(|id| q.register(Uuid::from_u128(id), space).unwrap());
    for (waiter, start) in [(&late, 23), (&same, 21), (&early, 21)] {
        let mut turn = waiter.turn().await.unwrap();
        turn.quoted(start, Some(1_000), true);
        turn.park();
    }
    q.capacity_changed();
    for waiter in [&early, &same, &late] {
        let first = q.state.lock().unwrap().waiters.front().unwrap().id;
        assert_eq!(first, waiter.id);
        waiter.turn().await.unwrap().claimed();
    }
    assert!(q.state.lock().unwrap().waiters.is_empty());
}

#[tokio::test]
async fn only_followers_of_a_full_workspace_can_sleep_until_the_heartbeat() {
    let q = DispatchQueue::default();
    let space = Uuid::from_u128(9);
    let waiters = [1, 2, 3, 4].map(|id| q.register(Uuid::from_u128(id), space).unwrap());
    for (i, waiter) in waiters.iter().enumerate() {
        let mut turn = waiter.turn().await.unwrap();
        let began = turn.began;
        turn.quoted(i as i64, Some(if i == 3 { 520 } else { 1_000 }), i != 2);
        turn.park();
        let state = q.state.lock().unwrap();
        let retry = state.waiters[i].retry_at.unwrap();
        match i {
            1 => assert_eq!(retry, began + Duration::from_millis(750)),
            3 => assert_eq!(retry, began + Duration::from_millis(270)),
            _ => assert!(retry <= Instant::now() + RECHECK),
        }
    }
    q.capacity_changed();
    let state = q.state.lock().unwrap();
    assert!(state.waiters[0].retry_at.is_none());
    assert!(state.waiters[1].retry_at.is_some());
}

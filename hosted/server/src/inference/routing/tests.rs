use super::*;
use serde_json::json;
use zenith_relay_core::scheduler::rotation::ExternalOutcome;

fn route(id: u128, mode: &str, weight: u32) -> Route {
    serde_json::from_value(json!({
        "item":Uuid::from_u128(id), "source":Uuid::from_u128(id + 10),
        "model":"fixture","endpoint":"http://127.0.0.1:1/v1","provider_revision":1,
        "proxy_revision":0,"uses_proxy":false,"input_bytes":1048576,
        "rate_revision":1,"cost":0,"busy":false,"priority":0,
        "account":{"physical":Uuid::from_u128(id + 100),"mode":mode,
            "priority":-(id as i32),"slots":1,"weight":weight,"windows":{},"limits":{}}
    }))
    .unwrap()
}

fn candidates(items: Vec<Route>) -> Candidates {
    Candidates {
        scope: Uuid::nil(),
        warm: None,
        mode: RotationMode::Automatic,
        workspace_busy: false,
        deferred: false,
        preceded: false,
        started_us: 0,
        rank_us: 0,
        live_ms: None,
        items,
    }
}

fn request(n: u64) -> RotationRequest {
    RotationRequest::new(RequestId(n), "fixture", "fixture")
}

#[test]
fn message_extensions_use_direct_grant_or_key_and_never_borrow_another_route() {
    let supplier = |id, endpoint, grant| {
        serde_json::from_value::<Route>(json!({
            "item":Uuid::from_u128(id),"source":Uuid::from_u128(id + 10),
            "model":"fixture","endpoint":endpoint,"provider_revision":1,
            "proxy_revision":0,"uses_proxy":false,"input_bytes":1048576,
            "rate_revision":1,"cost":0,"busy":false,"priority":0,
            "source_grant":grant,"included_grant":grant,
            "message_features":if id == 4 {vec!["reasoning"]} else {vec!["function_tools"]}
        }))
        .unwrap()
    };
    let direct = "https://api.anthropic.com/v1/messages";
    let key = || supplier(1, direct, false);
    let grant = || supplier(2, direct, true);
    let other = || supplier(3, "https://other.test/v1/messages", false);
    let required = [ProtocolFeature::FunctionTools].into();
    let scope = || SupplyScope {
        extensions: Some((WireApi::Messages, &required)),
        ..Default::default()
    };
    let mut supply = scope();
    let mut quote = candidates(vec![key(), grant(), other()]);
    supply.narrow(&mut quote);
    assert_eq!(quote.items.len(), 1);
    assert!(quote.items[0].included_grant);
    let mut later = candidates(vec![key(), other()]);
    supply.narrow(&mut later);
    assert!(later.items.is_empty());
    let mut independent = candidates(vec![key(), other(), supplier(4, direct, false)]);
    scope().narrow(&mut independent);
    assert_eq!(independent.items.len(), 1);
    assert_eq!(independent.items[0].item, Uuid::from_u128(1));
    let mut streaming = scope();
    streaming.stream = true;
    let mut plain_stream = candidates(vec![grant()]);
    streaming.narrow(&mut plain_stream);
    assert!(plain_stream.items.is_empty());
    let mut checked = grant();
    checked.supplier.message_stream_features = required.clone();
    let mut verified = candidates(vec![checked]);
    streaming.narrow(&mut verified);
    assert_eq!(verified.items.len(), 1);
}

#[test]
fn provider_windows_round_trip_and_late_quotes_cannot_reopen_a_spent_model() {
    let mut engine = RotationEngine::default();
    let mut req = request(1);
    for (at, left, expected) in [(100, 0, 2), (99, 40, 2), (102, 42, 1)] {
        let mut a = route(1, "failover", 1);
        a.account.as_mut().unwrap().policy.provider_budget = Some(
            serde_json::from_value(json!({
                "reserveBasisPoints": 150,
                "quota": {
                    "observedAtMs": at,
                    "windows": [{"model":"fixture","periodSeconds":60,"unit":"tokens",
                                 "limit":100,"remaining":left,"resetAtMs":300}]
                }
            }))
            .unwrap(),
        );
        let contest = Contest::new(
            candidates(vec![a, route(2, "failover", 1)]),
            &BTreeSet::new(),
            &mut req,
            0,
        );
        let lease = contest.reserve(&mut engine, &mut req, 110).unwrap();
        assert_eq!(lease.candidate_id, Uuid::from_u128(expected).to_string());
        assert!(engine.release_unstarted(lease.lease_id));
    }
}

#[test]
fn a_busy_or_removed_account_does_not_open_paid_supply_on_a_requote() {
    let api = || {
        let mut route = route(2, "automatic", 1);
        route.account = None;
        route.cost = 100;
        route
    };
    let mut scope = SupplyScope::default();
    let mut account = route(1, "automatic", 1);
    account.busy = true;
    let mut first = candidates(vec![account, api()]);
    scope.narrow(&mut first);
    assert_eq!(first.items.len(), 1);
    let mut req = request(1);
    let waiting = Contest::new(first, &BTreeSet::new(), &mut req, 0);
    assert!(waiting.busy && waiting.costs.is_empty());
    let mut later = candidates(vec![api()]);
    scope.narrow(&mut later);
    assert!(later.items.is_empty());
    let mut independent = candidates(vec![api()]);
    SupplyScope::default().narrow(&mut independent);
    assert_eq!(independent.items.len(), 1);
    let mut manual = candidates(vec![route(1, "automatic", 1), api()]);
    manual.mode = RotationMode::Failover;
    SupplyScope::default().narrow(&mut manual);
    assert_eq!(manual.items.len(), 2);
}

#[test]
fn partner_aliases_share_local_concurrency_but_do_not_charge_a_second_minute() {
    let mut engine = RotationEngine::default();
    let reserve = |engine: &mut RotationEngine, n, now| {
        let supplier = serde_json::from_value::<Route>(json!({
            "item":Uuid::from_u128(1 + u128::from(n % 2)),"source":Uuid::from_u128(11),
            "model":"fixture","endpoint":"https://api.x.ai/v1","provider_revision":1,
            "proxy_revision":0,"uses_proxy":false,"input_bytes":1048576,
            "rate_revision":1,"cost":0,"busy":false,"priority":0,
            "source_grant":true,"included_grant":true
        }))
        .unwrap();
        let mut req = request(n);
        let contest = Contest::new(candidates(vec![supplier]), &BTreeSet::new(), &mut req, 0);
        contest.reserve(engine, &mut req, now)
    };
    let abandoned = reserve(&mut engine, 1, 0).unwrap();
    assert!(reserve(&mut engine, 2, 0).is_err());
    assert!(engine.release_unstarted(abandoned.lease_id));
    for n in 3..=32 {
        let lease = reserve(&mut engine, n, n).unwrap();
        engine.confirm_external_claim_at(lease.lease_id, n);
        engine.confirm_external_claim_at(lease.lease_id, n);
        assert!(engine.finish_external_reservation(lease.lease_id, ExternalOutcome::Unscored, n));
    }
    let pending = reserve(&mut engine, 33, 59_999).unwrap();
    assert!(reserve(&mut engine, 34, 59_999).is_err());
    assert!(engine.release_unstarted(pending.lease_id));
}

#[test]
fn mixed_subscriptions_share_turns_without_granting_api_keys_or_bridge_features() {
    let supplier = |id, grant, included| {
        serde_json::from_value::<Route>(json!({
            "item":Uuid::from_u128(id), "source":Uuid::from_u128(id + 10),
            "model":"fixture","endpoint":"https://api.x.ai/v1","provider_revision":1,
            "proxy_revision":0,"uses_proxy":false,"input_bytes":1048576,
            "rate_revision":1,"cost":0,"busy":false,"priority":0,
            "source_grant":grant,"included_grant":included
        }))
        .unwrap()
    };
    let mixed = || {
        candidates(vec![
            supplier(1, true, true),
            route(2, "weighted_round_robin", 3),
            supplier(3, false, false),
            supplier(4, true, false),
        ])
    };
    let mut engine = RotationEngine::default();
    let mut scope = SupplyScope::default();
    let mut counts = [0; 2];
    for n in 1..=40 {
        let mut quote = mixed();
        scope.narrow(&mut quote);
        assert_eq!(quote.items.len(), 2);
        let mut req = request(n);
        let contest = Contest::new(quote, &BTreeSet::new(), &mut req, 0);
        assert!(contest.included);
        let lease = contest.reserve(&mut engine, &mut req, n).unwrap();
        let id = Uuid::parse_str(&lease.candidate_id).unwrap().as_u128() as usize;
        counts[id - 1] += 1;
        assert!(engine.finish_external_reservation(lease.lease_id, ExternalOutcome::Unscored, n));
    }
    assert_eq!(counts, [10, 30]);
    let mut busy = mixed();
    busy.items[1].busy = true;
    scope.narrow(&mut busy);
    let mut req = request(41);
    let contest = Contest::new(busy, &BTreeSet::new(), &mut req, 0);
    let lease = contest.reserve(&mut engine, &mut req, 41).unwrap();
    assert_eq!(lease.candidate_id, Uuid::from_u128(1).to_string());
    assert!(engine.release_unstarted(lease.lease_id));
    let mut tools = mixed();
    SupplyScope {
        extensions: Some((WireApi::Responses, &[ProtocolFeature::FunctionTools].into())),
        ..Default::default()
    }
    .narrow(&mut tools);
    assert_eq!(tools.items.len(), 1);
    assert!(tools.items[0].account.is_some());

    let mut scope = SupplyScope::default();
    let mut grant_only = candidates(vec![supplier(1, true, true)]);
    scope.narrow(&mut grant_only);
    let mut req = request(42);
    let contest = Contest::new(grant_only, &BTreeSet::new(), &mut req, 0);
    let lease = contest.reserve(&mut engine, &mut req, 42).unwrap();
    assert_eq!(lease.candidate_id, Uuid::from_u128(1).to_string());
    assert!(engine.release_unstarted(lease.lease_id));
    let mut after = candidates(vec![supplier(3, false, false), supplier(4, true, false)]);
    scope.narrow(&mut after);
    assert!(after.items.is_empty());
}

#[test]
fn a_fresh_quote_sees_other_workers_without_leaking_load_into_the_next_quote() {
    let mut engine = RotationEngine::default();
    let mut req = request(1);
    for (load, mode, expected) in [(2, "automatic", 2), (0, "automatic", 1), (2, "failover", 1)] {
        let mut items = vec![route(1, mode, 1), route(2, mode, 1)];
        for row in &mut items {
            row.account.as_mut().unwrap().policy.slots = 4;
        }
        items[0].account.as_mut().unwrap().occupied = load;
        let contest = Contest::new(candidates(items), &BTreeSet::new(), &mut req, 0);
        let lease = contest.reserve(&mut engine, &mut req, 1).unwrap();
        assert_eq!(lease.candidate_id, Uuid::from_u128(expected).to_string());
        assert!(engine.release_unstarted(lease.lease_id));
    }
}

#[test]
fn shared_affinity_work_changes_only_this_automatic_quote_across_workers() {
    let mut req = request(1);
    for (load, mode, expected) in [
        (24, "automatic", 2),
        (0, "automatic", 1),
        (24, "weighted_round_robin", 1),
    ] {
        let mut items = vec![route(1, mode, 1), route(2, mode, 1)];
        items[0].account.as_mut().unwrap().policy.affinity_work = load;
        let contest = Contest::new(candidates(items), &BTreeSet::new(), &mut req, 0);
        for _ in 0..2 {
            let mut engine = RotationEngine::default();
            let lease = contest.reserve(&mut engine, &mut req, 100).unwrap();
            assert_eq!(lease.candidate_id, Uuid::from_u128(expected).to_string());
            assert!(engine.release_unstarted(lease.lease_id));
        }
    }
}

#[test]
fn automatic_requotes_share_unmeasured_capacity_and_preserve_credit_evidence() {
    use crate::inference::account_rotation::{CreditReading, Reading};
    let mut engine = RotationEngine::default();
    engine.set_quota_stale_after_ms(10);
    let mut counts = [0; 2];
    for n in 1..=100 {
        let mut items = vec![route(1, "automatic", 1), route(2, "automatic", 1)];
        items[1].account.as_mut().unwrap().policy.quota = Some(Reading {
            remaining: 8_000,
            observed_ms: 100,
            reader: None,
            valid_until_ms: None,
            block_when_exhausted: false,
            expected_reset_at_ms: None,
        });
        let mut req = request(n);
        let contest = Contest::new(candidates(items), &BTreeSet::new(), &mut req, 0);
        let lease = contest.reserve(&mut engine, &mut req, 100).unwrap();
        let index = Uuid::parse_str(&lease.candidate_id).unwrap().as_u128() as usize - 1;
        assert_eq!(
            index,
            (n as usize - 1) % 2,
            "a reading alone cannot break a tie"
        );
        counts[index] += 1;
        engine.confirm_external_claim(lease.lease_id);
        assert!(engine.finish_external_reservation(lease.lease_id, ExternalOutcome::Unscored, 100));
    }
    assert_eq!(counts, [50, 50]);
    let mut account = route(1, "automatic", 1).account.unwrap();
    let id = Uuid::from_u128(1).to_string();
    account.policy.credits = Some(CreditReading {
        remaining: Some(500_000),
        unlimited: false,
        observed_ms: Some(100),
        reset_at_ms: None,
    });
    account.policy =
        serde_json::from_value(serde_json::to_value(&account.policy).unwrap()).unwrap();
    account.install(&mut engine, &id, "fixture").unwrap();
    let owned = request(101).with_owner(&id);
    assert!(engine.select(&owned, 110).is_some());
    assert!(
        engine.select(&owned, 111).is_none(),
        "expired credit is not an unknown quota"
    );
    account.policy.credits = None;
    account.install(&mut engine, &id, "fixture").unwrap();
    let row = engine
        .decision_trace(&owned, 110)
        .candidates
        .into_iter()
        .find(|c| c.candidate_id == id)
        .unwrap();
    assert_eq!(row.provider_credits_micro_units, None);
    assert!(row.quota_unobserved);
}

#[test]
fn a_linked_window_can_outlive_ranking_but_not_its_reader_or_reset() {
    use crate::inference::account_rotation::{Policy, Reading, WindowReader};
    use zenith_relay_core::quota::{
        AccountQuotaEvidence, AccountQuotaWindow, QuotaSnapshot, QuotaWindow, QuotaWindowInput,
        QuotaWindowKind, ResetTime,
    };
    let window = |kind, minutes, end| {
        QuotaWindow::normalize(
            QuotaWindowInput {
                kind,
                available_percent: Some(82.0),
                explicitly_full: None,
                reset: Some(ResetTime::AbsoluteUnixMilliseconds(end)),
                window_minutes: Some(minutes),
                provider_cycle_id: None,
                observed_at_ms: 90,
            },
            None,
        )
        .unwrap()
    };
    let windows = AccountQuotaEvidence::from_snapshot(&QuotaSnapshot {
        primary: Some(window(QuotaWindowKind::Primary, 300, 200)),
        secondary: Some(window(QuotaWindowKind::Secondary, 10_080, 110)),
        updated_at_ms: Some(90),
        ..Default::default()
    });
    let reader = Uuid::from_u128(42);
    let mut engine = RotationEngine::default();
    let mut account = route(1, "automatic", 1).account.unwrap();
    account
        .policy
        .limits
        .set_basis_points(AccountQuotaWindow::FiveHours, 8_000)
        .unwrap();
    for (at, expires_at_ms, ready) in [
        (109, 300, true),
        (110, 300, true),
        (150, 150, false),
        (199, 300, true),
        (200, 300, false),
    ] {
        account.policy.quota = (at < 110).then_some(Reading {
            remaining: 8_200,
            observed_ms: 90,
            reader: Some(reader),
            valid_until_ms: Some(110),
            block_when_exhausted: true,
            expected_reset_at_ms: None,
        });
        account.policy.readers = vec![WindowReader {
            reader,
            windows,
            excel_bps: true,
            expires_at_ms,
        }];
        account.policy =
            serde_json::from_value::<Policy>(serde_json::to_value(&account.policy).unwrap())
                .unwrap();
        account.install(&mut engine, "account", "fixture").unwrap();
        assert_eq!(engine.select(&request(1), at).is_some(), ready, "at {at}");
        let trace = engine.decision_trace(&request(2), at);
        assert_eq!(
            trace.candidates[0].quota_remaining_basis_points,
            (at < 110).then_some(8_200)
        );
    }
    account.policy.readers.clear();
    account.install(&mut engine, "account", "fixture").unwrap();
    assert!(engine.select(&request(3), 150).is_none());

    // A different reader sorts ahead by its opaque id but loses the tie
    // on the controller. Its low reading must not replace the first one.
    let mut low = serde_json::to_value(windows).unwrap();
    low["fiveHours"]["available"] = json!(100);
    account.policy.readers = vec![
        WindowReader {
            reader,
            windows,
            excel_bps: true,
            expires_at_ms: 180,
        },
        WindowReader {
            reader: Uuid::from_u128(1),
            windows: serde_json::from_value(low).unwrap(),
            excel_bps: true,
            expires_at_ms: 200,
        },
    ];
    account.install(&mut engine, "account", "fixture").unwrap();
    assert!(engine.select(&request(4), 150).is_some());
    assert!(engine.select(&request(5), 180).is_none());
}

#[test]
fn refreshed_account_quotes_keep_burn_history_only_for_the_same_reader_and_reset() {
    use crate::inference::account_rotation::Reading;
    use zenith_relay_core::quota::{
        AccountQuotaEvidence, QuotaSnapshot, QuotaWindow, QuotaWindowInput, QuotaWindowKind,
        ResetTime,
    };
    const HOUR: u64 = 3_600_000;
    for reader in [None, Some(Uuid::from_u128(42))] {
        let mut engine = RotationEngine::default();
        let mut account = route(1, "automatic", 1).account.unwrap();
        let peer = route(2, "automatic", 1).account.unwrap();
        peer.install(&mut engine, "peer", "fixture").unwrap();
        let next_reader = reader.map(|_| Uuid::from_u128(43));
        for (elapsed, remaining, reset, reader, expected) in [
            (0, 9000, 2 * HOUR, reader, 8),
            (30_000, 8000, 2 * HOUR, reader, 8),
            (60_000, 7000, 2 * HOUR, reader, 1),
            (60_000, 7000, 2 * HOUR, reader, 1),
            // Only a changed reader invalidates the burn rate before the reset.
            (
                90_000,
                7000,
                2 * HOUR,
                next_reader,
                if reader.is_some() { 8 } else { 1 },
            ),
            (120_000, 7000, 3 * HOUR, next_reader, 4),
        ] {
            let at = HOUR + elapsed;
            account.policy.slots = if elapsed < 60_000 { 1 } else { 2 };
            account.policy.quota = Some(Reading {
                remaining,
                observed_ms: at,
                reader,
                valid_until_ms: Some(reset),
                block_when_exhausted: false,
                expected_reset_at_ms: Some(reset),
            });
            account.policy.windows = AccountQuotaEvidence::from_snapshot(&QuotaSnapshot {
                primary: Some(
                    QuotaWindow::normalize(
                        QuotaWindowInput {
                            kind: QuotaWindowKind::Primary,
                            available_percent: Some(remaining as f64 / 100.0),
                            explicitly_full: None,
                            reset: Some(ResetTime::AbsoluteUnixMilliseconds(reset)),
                            window_minutes: Some(300),
                            provider_cycle_id: None,
                            observed_at_ms: at,
                        },
                        None,
                    )
                    .unwrap(),
                ),
                updated_at_ms: Some(at),
                ..Default::default()
            });
            account.install(&mut engine, "account", "fixture").unwrap();
            let trace = engine.decision_trace(&request(1), at);
            let row = trace
                .candidates
                .iter()
                .find(|c| c.candidate_id == "account")
                .unwrap();
            assert_eq!(
                row.effective_weight,
                Some(expected),
                "{elapsed} ms, reader {reader:?}"
            );
        }
    }
}

#[test]
fn included_capacity_uses_saved_shares_and_never_reuses_an_unquoted_member() {
    let mut engine = RotationEngine::default();
    let mut counts = [0; 2];
    for n in 1..=40 {
        let mut req = request(n);
        let items = [1, 3]
            .into_iter()
            .enumerate()
            .map(|(index, weight)| route(index as u128 + 1, "weighted_round_robin", weight))
            .collect();
        let contest = Contest::new(candidates(items), &BTreeSet::new(), &mut req, 0);
        let lease = contest.reserve(&mut engine, &mut req, n).unwrap();
        let id = Uuid::parse_str(&lease.candidate_id).unwrap().as_u128() as usize;
        counts[id - 1] += 1;
        engine.finish_external_reservation(
            lease.lease_id,
            ExternalOutcome::Completed {
                first_output_ms: None,
            },
            n,
        );
    }
    assert_eq!(counts, [10, 30]);
    let mut req = request(41);
    let contest = Contest::new(
        candidates(vec![route(2, "failover", 1)]),
        &BTreeSet::new(),
        &mut req,
        0,
    );
    assert_eq!(
        contest
            .reserve(&mut engine, &mut req, 41)
            .unwrap()
            .candidate_id,
        Uuid::from_u128(2).to_string()
    );
}

#[test]
fn account_limit_changes_cover_idle_aliases_and_do_not_release_live_permits() {
    let mut engine = RotationEngine::default();
    let mut account = route(1, "automatic", 1).account.unwrap();
    account.install(&mut engine, "old", "old-model").unwrap();
    account.install(&mut engine, "live", "fixture").unwrap();
    let first = engine.reserve(&request(1), 1).unwrap();
    assert!(engine.reserve(&request(2), 2).is_err());
    account.policy.slots = 2;
    account.install(&mut engine, "live", "fixture").unwrap();
    let second = engine.reserve(&request(3), 3).unwrap();
    account.policy.slots = 1;
    account.install(&mut engine, "old", "old-model").unwrap();
    assert_eq!(engine.active_leases(), 2);
    engine.release_unstarted(first.lease_id);
    assert!(engine.reserve(&request(4), 4).is_err());
    engine.release_unstarted(second.lease_id);
    assert!(engine.reserve(&request(5), 5).is_ok());
}

#[test]
fn zero_cost_grace_requires_real_large_reads_and_a_ready_spare() {
    let mut req = request(1);
    let owner = Uuid::from_u128(1);
    let spare = Uuid::from_u128(3);
    for (reads, input, rate, delay) in [
        (0, 100_000, 1, None),
        (4095, 4095, 1, None),
        (4096, 4096, 1, Some(8)),
        (32_769, 40_000, 1, Some(16)),
        (90_000, 100_000, 1, Some(25)),
        (65_000, 100_000, 1, None),
        (90_000, 100_000, 2, None),
    ] {
        let mut busy = route(1, "automatic", 1);
        busy.busy = true;
        busy.rank_cost = Some(0);
        let hint = crate::inference::cache_affinity::Warm {
            item: owner,
            rate_revision: rate,
            input_bytes: 500_000,
            input_tokens: input,
            reads,
            spare: Some(spare),
            spare_revision: Some(1),
        };
        let mut quote = candidates(vec![
            busy,
            route(2, "automatic", 1),
            route(3, "automatic", 1),
        ]);
        quote.warm = Some(hint);
        let contest = Contest::new(quote, &BTreeSet::new(), &mut req, 500_000);
        assert_eq!(contest.grace, delay.map(Duration::from_millis));
        if rate == 1 {
            assert_eq!(contest.spillover_for, Some(owner));
            let mut engine = RotationEngine::default();
            assert_eq!(
                contest
                    .reserve(&mut engine, &mut req, 1)
                    .unwrap()
                    .candidate_id,
                spare.to_string()
            );
        }
        let mut quote = candidates(vec![route(1, "automatic", 1), route(3, "automatic", 1)]);
        quote.warm = Some(crate::inference::cache_affinity::Warm {
            spare_revision: Some(2),
            ..hint
        });
        Contest::new(quote, &BTreeSet::new(), &mut req, 499_999);
        assert!(req.warm_fallbacks.is_empty());
    }
}

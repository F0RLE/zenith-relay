use super::*;
use zenith_relay_core::providers::chatgpt::OAuthClientKind;
use zenith_relay_core::quota::QuotaWindowKind;

const DAY: u64 = 86_400_000;
const BASE: u64 = 10 * DAY;
const RESET: u64 = BASE + 4 * DAY;
const STEP: u64 = 90_000;
const PRICE: &str = "fixture-v1";
const KEY: &str = "shared-fixture-ledger";
const A: Uuid = Uuid::from_u128(1);
const B: Uuid = Uuid::from_u128(2);
const OTHER: Uuid = Uuid::from_u128(3);

fn window(at: u64, remaining: u16) -> QuotaWindow {
    QuotaWindow {
        kind: QuotaWindowKind::Secondary,
        provider_cycle_id: None,
        window_start_ms: Some(BASE - 3 * DAY),
        available_basis_points: Some(remaining),
        explicitly_full: Some(remaining == 10_000),
        reset_at_ms: Some(RESET),
        window_minutes: Some(10_080),
        observed_at_ms: at,
        full_transition_fingerprint: None,
        exhaustion_transition_fingerprint: None,
    }
}

fn input(window: QuotaWindow) -> Inputs {
    Inputs {
        by_account: BTreeMap::from([(A, KEY.into()), (B, KEY.into())]),
        ledgers: BTreeMap::from([(
            KEY.into(),
            Ledger {
                members: BTreeSet::from([A, B]),
                source: Some(("plus".into(), window)),
            },
        )]),
    }
}

fn send(binding: Uuid, at: u64, cost: Option<u64>, revision: &str) -> Send {
    Send {
        binding,
        at,
        cost,
        revision: Some(revision.into()),
    }
}

fn baseline() -> Tracker {
    let mut tracker = Tracker::new(BASE - 1);
    let view = tracker.update(
        input(window(BASE, 9_000)),
        VecDeque::new(),
        0,
        Some(PRICE),
        BASE,
    );
    assert!(view.values.is_empty());
    tracker
}

fn paired(tracker: &mut Tracker) -> Forecasts {
    tracker.update(
        input(window(BASE + STEP, 8_000)),
        VecDeque::from([
            send(A, BASE + 1, Some(600_000), PRICE),
            send(OTHER, BASE + 2, Some(9_000_000), PRICE),
            send(B, BASE + 3, Some(400_000), PRICE),
        ]),
        0,
        Some(PRICE),
        BASE + STEP,
    )
}

#[test]
fn pairs_only_the_shared_week_and_its_sends() {
    let mut tracker = baseline();
    let view = paired(&mut tracker);
    assert_eq!(view.by_account[&A], view.by_account[&B]);
    assert_eq!(view.values.len(), 1);
    let result = &view.values[KEY];
    assert_eq!(result.calibration.median_micro_usd, Some(10_000_000));
    assert_eq!(result.available_basis_points, 8_000);
    assert_eq!(
        result.calibration.valid_until_ms,
        BASE + WEEKLY_CAPACITY_MAX_AGE_MS
    );
}

#[test]
fn unknown_sends_wrong_tariff_and_a_gap_in_capture_invalidate_the_interval() {
    for (sample, dropped) in [
        (send(B, BASE + 2, None, PRICE), 0),
        (send(B, BASE + 2, Some(400_000), "other-revision"), 0),
        (send(B, BASE + 2, Some(400_000), PRICE), BASE + 1),
    ] {
        let mut tracker = baseline();
        let view = tracker.update(
            input(window(BASE + STEP, 8_000)),
            VecDeque::from([send(A, BASE + 1, Some(600_000), PRICE), sample]),
            dropped,
            Some(PRICE),
            BASE + STEP,
        );
        assert!(view.values.is_empty());
    }
}

#[test]
fn missing_price_or_a_stale_replaced_or_increased_window_does_not_keep_old_value() {
    let updates = [
        (input(window(BASE + STEP, 8_000)), None, BASE + STEP),
        (
            input(window(BASE + STEP, 8_000)),
            Some("new-price"),
            BASE + STEP,
        ),
        (
            input(window(BASE + STEP, 8_000)),
            Some(PRICE),
            BASE + WEEKLY_CAPACITY_MAX_AGE_MS,
        ),
        (
            input(window(BASE + STEP * 2, 9_000)),
            Some(PRICE),
            BASE + STEP * 2,
        ),
        (
            input(QuotaWindow {
                reset_at_ms: Some(RESET + DAY),
                ..window(BASE + STEP * 2, 7_000)
            }),
            Some(PRICE),
            BASE + STEP * 2,
        ),
        (Inputs::default(), Some(PRICE), BASE + STEP),
    ];
    for (inputs, revision, now) in updates {
        let mut tracker = baseline();
        assert_eq!(paired(&mut tracker).values.len(), 1);
        assert!(
            tracker
                .update(inputs, VecDeque::new(), 0, revision, now)
                .values
                .is_empty()
        );
    }
}

#[test]
fn a_new_provider_binding_cannot_reuse_the_old_interval() {
    let mut tracker = baseline();
    let mut inputs = input(window(BASE + STEP, 8_000));
    inputs.ledgers.get_mut(KEY).unwrap().members = BTreeSet::from([A, OTHER]);
    assert!(
        tracker
            .update(
                inputs,
                VecDeque::from([send(A, BASE + 1, Some(600_000), PRICE)]),
                0,
                Some(PRICE),
                BASE + STEP
            )
            .values
            .is_empty()
    );
}

#[test]
fn siwc_uses_a_verified_linked_ledger_without_providing_the_weekly_window() {
    use crate::auth::local_accounts::{
        pool::tests::{account, native_account},
        store::fixture_store,
    };
    use zenith_relay_core::accounts::AccountRouteGroup;

    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let mut siwc = account(&store);
    let mut excel = native_account(
        &store,
        OAuthClientKind::ExcelBps,
        "synthetic-excel",
        "http://excel.example.test:8080",
    );
    // An older inventory can have a saved plan even if the latest
    // subscription observation did not identify it.
    excel.operating.subscription.plan_type = Some("unknown".into());
    excel.operating.quota.secondary = Some(window(BASE, 9_000));
    siwc.operating.quota.secondary = Some(window(BASE + 1, 1));
    let outside = account(&store);
    store.routes.push(AccountRouteGroup {
        account_ids: vec![siwc.id.to_string(), excel.id.to_string()],
        selected_account_id: siwc.id.to_string(),
        notes_account_id: None,
    });
    let (siwc_id, excel_id, outside_id) = (siwc.id, excel.id, outside.id);
    store.accounts.extend([siwc, excel, outside]);
    let inputs = Inputs::from_store(&store, BASE + 1);
    assert_eq!(inputs.by_account[&siwc_id], inputs.by_account[&excel_id]);
    assert!(!inputs.by_account.contains_key(&outside_id));
    let ledger = &inputs.ledgers[&inputs.by_account[&siwc_id]];
    let (plan, window) = ledger.source.as_ref().unwrap();
    assert_eq!(plan, "plus");
    assert_eq!(window.available_basis_points, Some(9_000));
    assert_eq!(ledger.members.len(), 2);
}

use super::*;
use crate::auth::local_accounts::{
    inventory_view, pool::tests::native_account, store::fixture_store,
};
use serde_json::json;
use zenith_relay_core::{
    WireApi,
    accounts::AccountRouteGroup,
    pricing::{PricingCacheEnvelope, PricingCacheStore},
    providers::chatgpt::OAuthClientKind,
};

fn prices() -> PricingCacheEnvelope {
    PricingCacheEnvelope::new(
        json!({"openai/gpt-economics-fixture": {
            "litellm_provider": "openai",
            "input_cost_per_token": 0.000002,
            "cache_read_input_token_cost": 0.0000005,
            "output_cost_per_token": 0.000004,
        }}),
        "fixture-v1".into(),
        now_ms(),
    )
    .unwrap()
}

fn send(id: Uuid) -> UsageEvent {
    UsageEvent {
        request_id: "synthetic-request".into(),
        attempt: 1,
        local_key_id: "fixture".into(),
        source_id: id.to_string(),
        candidate_id: Some(id.to_string()),
        account_id: Some(id.to_string()),
        account_token_generation: None,
        account_token_revision: None,
        client_context_id: None,
        tool_use: Default::default(),
        cooldown_scope: None,
        retry_at_ms: None,
        consecutive_failures: None,
        latency_ms: 10,
        ttft_ms: None,
        generation_ms: None,
        input_tokens: Some(1_000),
        cached_input_tokens: Some(400),
        cache_write_input_tokens: None,
        cache_write_ttl: None,
        reasoning_tokens: None,
        output_tokens: Some(200),
        total_tokens: Some(1_200),
        quota_snapshot: None,
        routing: None,
        requested_model: None,
        resolved_model: Some("gpt-economics-fixture".into()),
        requested_reasoning_effort: None,
        effective_reasoning_effort: None,
        wire_api: WireApi::Responses,
        transport: Default::default(),
        service_tier: Default::default(),
        applied_service_tier: None,
        success: true,
        http_status: 200,
        error_category: None,
        upstream_error: None,
        image_usage: None,
    }
}

#[test]
fn prices_observed_cache_and_output_without_turning_missing_usage_into_zero() {
    let catalog = prices().catalog().unwrap();
    let mut event = send(Uuid::new_v4());
    let sample = value_send(&event, &catalog).unwrap();
    assert_eq!(
        sample.value,
        Some(UsageValue {
            micro_usd: 2_200,
            priced_tokens: 1_200,
            unpriced_tokens: 0
        })
    );
    assert_eq!(sample.weekly_cost, Some(2_200));
    assert!(!sample.incomplete);

    let unpriced = value_send(&event, &EMPTY_PRICES).unwrap();
    assert_eq!(unpriced.value.unwrap().unpriced_tokens, 1_200);
    assert_eq!(unpriced.weekly_cost, None);

    event.cached_input_tokens = None;
    let partial = value_send(&event, &catalog).unwrap();
    assert!(partial.value.unwrap().micro_usd > 0);
    assert!(partial.incomplete);
    assert_eq!(partial.weekly_cost, None);

    event.input_tokens = None;
    event.output_tokens = None;
    event.total_tokens = None;
    let missing = value_send(&event, &catalog).unwrap();
    assert_eq!(missing.value, None);
    assert!(missing.incomplete);
    event.attempt = 0;
    assert!(value_send(&event, &catalog).is_none());
}

#[test]
fn private_discount_estimates_use_exact_recent_sends_and_keep_the_official_totals() {
    use crate::auth::local_accounts::{pool::sale_pricing::Scope, store::SaleDiscounts};
    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    let path = store.sidecar("litellm-prices.json");
    PricingCacheStore::new(path.clone())
        .write(&prices())
        .unwrap();
    let mut row = native_account(
        &store,
        OAuthClientKind::Codex,
        "synthetic",
        "http://proxy.example.test:8080",
    );
    row.operating.in_pool = true;
    let id = row.id;
    let binding = row.operating.binding;
    store.accounts.push(row);
    let economics = Economics::open(&store, Some(PricingCatalogLoader::open(path).unwrap()));
    let event = send(binding);
    economics.observe(id, binding, &event);
    economics.observe(id, binding, &event);
    let groups = [(event.resolved_model.clone().unwrap(), "other".to_owned())].into();
    let group = Scope::Group("other".into());
    let proposal = SaleDiscounts {
        groups: [("other".into(), 5_000)].into(),
        ..Default::default()
    };
    let compare = |store: &Store, scope: &Scope, now| {
        economics.compare_discounts(store, &groups, scope, &proposal, now)
    };
    assert_eq!(compare(&store, &group, now_ms()), (1, 2_200, 1_100));
    assert_eq!(
        mutex(&economics.capture).totals[&id]
            .value
            .unwrap()
            .micro_usd,
        2_200
    );
    assert_eq!(
        compare(&store, &Scope::Group("openai".into()), now_ms()),
        (0, 0, 0)
    );
    assert_eq!(
        compare(&store, &Scope::Model("other".into()), now_ms()),
        (0, 0, 0)
    );
    for n in 0..4 {
        let mut partial = event.clone();
        partial.request_id = format!("unusable-{n}");
        match n {
            0 => partial.cached_input_tokens = None,
            1 => partial.success = false,
            2 => partial.applied_service_tier = Some("unknown-tier".into()),
            _ => partial.cache_write_input_tokens = Some(1),
        }
        economics.observe(id, binding, &partial);
    }
    store.accounts[0]
        .operating
        .member_rules
        .sale_pricing
        .discount_bps = Some(0);
    assert_eq!(compare(&store, &group, now_ms()), (1, 2_200, 2_200));
    assert_eq!(compare(&store, &group, now_ms() + 604_800_001), (0, 0, 0));
    store.accounts[0].operating.binding = Uuid::new_v4();
    assert_eq!(compare(&store, &group, now_ms()), (0, 0, 0));
    economics.flush();
    let saved = std::fs::read_to_string(store.sidecar("pool-usage-v1.json")).unwrap();
    assert!(!saved.contains("gpt-economics-fixture") && !saved.contains("synthetic-request"));
}

#[test]
fn incomplete_generation_without_token_counts_keeps_the_weekly_interval_unknown() {
    let catalog = prices().catalog().unwrap();
    let mut event = send(Uuid::new_v4());
    event.success = false;
    event.input_tokens = None;
    event.cached_input_tokens = None;
    event.output_tokens = None;
    event.total_tokens = None;
    event.error_category = Some(error_codes::RESPONSE_INCOMPLETE.into());
    let sample = value_send(&event, &catalog).unwrap();
    assert_eq!(sample.value, None);
    assert_eq!(sample.weekly_cost, None);
    assert!(sample.incomplete);

    event.http_status = 401;
    event.error_category = Some(error_codes::UPSTREAM_UNAUTHORIZED.into());
    assert!(value_send(&event, &catalog).is_none());
}

#[tokio::test]
async fn callback_persists_each_send_and_inventory_uses_linked_history_with_one_purchase_cost() {
    use crate::auth::local_accounts::pool::usage::Observer;

    let root = tempfile::tempdir().unwrap();
    let mut store = fixture_store(root.path());
    PricingCacheStore::new(store.sidecar("litellm-prices.json"))
        .write(&prices())
        .unwrap();
    let mut excel = native_account(
        &store,
        OAuthClientKind::ExcelBps,
        "synthetic-excel",
        "http://excel.example.test:8080",
    );
    let mut codex = native_account(
        &store,
        OAuthClientKind::Codex,
        "synthetic-codex",
        "http://codex.example.test:8080",
    );
    excel.operating.member_rules.purchase_cost_micro_usd = Some(9_000_000);
    codex.operating.member_rules.purchase_cost_micro_usd = Some(5_000_000);
    store.routes.push(AccountRouteGroup {
        account_ids: vec![excel.id.to_string(), codex.id.to_string()],
        selected_account_id: codex.id.to_string(),
        notes_account_id: None,
    });
    store.accounts.extend([excel, codex]);
    let bindings = store
        .accounts
        .iter()
        .map(|row| (row.id, (row.operating.binding, row.operating.revision)))
        .collect();
    let loader = || Some(PricingCatalogLoader::open(store.sidecar("litellm-prices.json")).unwrap());
    let economics = Arc::new(Economics::open(&store, loader()));
    let callback = Observer::new(economics.clone()).callback(&bindings);

    let mut first = send(store.accounts[0].operating.binding);
    first.success = false;
    first.routing = Some(serde_json::from_value(json!({
        "reason": "only_eligible", "eligibleCandidates": 1, "inFlightBefore": 0, "dispatchesBefore": 0,
        "attemptOutcome": "tool_discovery",
    })).unwrap());
    callback(first.clone());
    let mut repeated = first.clone();
    repeated.routing.as_mut().unwrap().attempt_outcome = Some(AttemptOutcome::ReturnedFailure);
    callback(repeated);
    let mut second = send(store.accounts[1].operating.binding);
    second.attempt = 2;
    callback(second);
    let mut finalization = first;
    finalization.routing = Some(serde_json::from_value(json!({
        "reason": "only_eligible", "eligibleCandidates": 1, "inFlightBefore": 0, "dispatchesBefore": 0,
        "requestTiming": { "durationMs": 10, "projectionOnly": true },
    })).unwrap());
    callback(finalization);
    callback(send(Uuid::new_v4()));
    economics.flush();

    let reopened = Economics::open(&store, loader());
    let snapshot = reopened.snapshot(&store, now_ms());
    let inventory = inventory_view(&store, now_ms(), &Default::default(), &snapshot, |_| None);
    let cards = inventory["items"].as_array().unwrap();
    assert_eq!(cards.len(), 1);
    let value = &cards[0]["economics"];
    assert_eq!(
        value["api_equivalent"],
        json!({"microUsd": 4_400, "pricedTokens": 2_400, "unpricedTokens": 0})
    );
    let part = json!({"microUsd": 2_200, "pricedTokens": 1_200, "unpricedTokens": 0});
    assert_eq!(
        value["methods"],
        json!([
            {"clientKind": "codex", "apiEquivalent": part, "incomplete": false},
            {"clientKind": "excel_bps", "apiEquivalent": part, "incomplete": false}
        ])
    );
    assert_eq!(value["purchase_cost_micro_usd"], 5_000_000);
    assert_eq!(value["usage_incomplete"], false);
    assert_eq!(value["ledger_key"].as_str().unwrap().len(), 64);
    assert!(value["quota_window_usage"].is_null());
}

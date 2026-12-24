use super::*;
use crate::{
    ActiveModelRuntime, ApiEquivalentSummary, ApiModelPriceOverride, CandidateKind,
    CandidateRuntimeSnapshot, GatewayRuntime, GatewayRuntimeOptions, LocalGatewayKey,
    MessagesReasoningMode, PriceEvidence, ProviderSource, RuntimeLocalKey, RuntimeSource,
    SourceAdapter, SourcePricingMetadata, SourceProtocolBinding,
};
use crate::{
    CandidateHealth, CandidateQuota,
    accounts::{AccountAuthState, AccountHealthState},
    model_metadata::ModelMetadataCatalog,
    quota::{QuotaSnapshot, QuotaWindow, QuotaWindowKind, Subscription, SubscriptionStatus},
};
use std::sync::Arc;
mod account_economics;
mod accounts;
mod endpoint_projection;
mod inventory;
mod pricing;
mod reasoning;
mod rotation_display;
mod speed;

fn runtime_candidate(
    candidate_id: &str,
    kind: CandidateKind,
    member_id: &str,
    available: bool,
) -> CandidateRuntimeSnapshot {
    CandidateRuntimeSnapshot {
        candidate_id: candidate_id.into(),
        dispatch_slots: 1,
        minute_wait: false,
        runtime_wait: false,
        affinity_work: 0,
        display_rank: 0,
        member_key: match kind {
            CandidateKind::OAuthAccount => crate::scheduler::account_member_key(member_id),
            CandidateKind::ApiSource => crate::scheduler::source_member_key(member_id),
        },
        kind,
        available,
        quota_wait: false,
        linked_quota_wait: false,
        balance_wait: false,
        capacity_wait: false,
        next_for_new_request: false,
        selection_rank: None,
        resource_headroom: None,
        activity_revision: 0,
        runtime_id: 0,
        in_flight: 0,
        active_request_count: 0,
        active_models: Vec::<ActiveModelRuntime>::new(),
        model_retries: Vec::new(),
        all_models_have_retry: false,
        last_used_at_ms: None,
        next_retry_at_ms: None,
        recovery_at_ms: None,
        half_open: false,
        dispatches: 0,
    }
}

fn runtime_account(id: &str, available: bool) -> CandidateRuntimeSnapshot {
    runtime_candidate(id, CandidateKind::OAuthAccount, id, available)
}

fn runtime_source(route: &str, owner: &str, available: bool) -> CandidateRuntimeSnapshot {
    runtime_candidate(route, CandidateKind::ApiSource, owner, available)
}

#[test]
fn account_route_metadata_is_backward_compatible_and_round_trips() {
    let mut legacy = serde_json::to_value(account_summary(true, &["model-fixture"])).unwrap();
    legacy.as_object_mut().unwrap().remove("routeGroupId");
    legacy.as_object_mut().unwrap().remove("routeInactive");
    let mut restored: AccountSummary = serde_json::from_value(legacy).unwrap();
    assert!(restored.route_group_id.is_none());
    assert!(!restored.route_inactive);
    restored.route_group_id = Some("account_fixture".into());
    restored.route_inactive = true;
    let decoded: AccountSummary =
        serde_json::from_value(serde_json::to_value(&restored).unwrap()).unwrap();
    assert_eq!(decoded, restored);
}

fn account_summary(in_pool: bool, models: &[&str]) -> AccountSummary {
    AccountSummary {
        route_group_id: None,
        route_inactive: false,
        linked_metadata_eligible: false,
        gateway_binding_available: false,
        credit_balance_key: None,
        oauth_client_kind: Some(crate::providers::chatgpt::OAuthClientKind::Codex.into()),
        id: "account".into(),
        label: "Account".into(),
        identity_hint: "account".into(),
        provider_family: None,
        validation_url: None,
        basis_points_available: false,
        basis_points_enabled: false,
        credential_diagnostics: None,
        enabled: true,
        in_pool,
        draining: false,
        operational_status: OperationalStatus::Rotation,
        auth_state: AccountAuthState::Active,
        health: "healthy".into(),
        models: models.iter().map(ToString::to_string).collect(),
        pool_eligible: !models.is_empty(),
        image_generation_restriction: None,
        allowed_models: Vec::new(),
        excluded_models: Vec::new(),
        priority: 0,
        weight: 1,
        api_equivalent: ApiEquivalentSummary::default(),
        economics: None,
        weekly_capacity_coverage: None,
        quota_window_usage: None,
        purchase_cost_micro_usd: None,
        sale_pricing: Default::default(),
        subscription: Subscription::default(),
        quota: QuotaSnapshot::default(),
        quota_limit_source_account_id: None,
        quota_limit_controls: Vec::new(),
        quota_refresh_status: QuotaRefreshStatus::default(),
        refresh_state: AccountRefreshState::default(),
        secret_available: true,
        recovery_required: false,
        proxy_mode: ProxyMode::Direct,
        proxy_available: true,
        proxy_id: None,
        routing_block_reason: None,
        last_error_code: None,
        client_auth_status: None,
        last_client_login_redirect_at_ms: None,
    }
}

fn source_summary(id: &str, models: &[&str]) -> SourceSummary {
    SourceSummary {
        resolved_protocol_bindings: None,
        id: id.into(),
        name: id.into(),
        enabled: true,
        in_pool: true,
        draining: false,
        operational_status: OperationalStatus::Rotation,
        base_url: "https://example.test/v1".into(),
        pricing_provider: None,
        official_provider_family: None,
        proxy_id: None,
        wire_api: WireApi::Responses,
        protocol_bindings: Vec::new(),
        protocol_config: crate::SourceProtocolConfig::default(),
        models: models.iter().map(ToString::to_string).collect(),
        allowed_models: Vec::new(),
        excluded_models: Vec::new(),
        priority: 0,
        weight: 1,
        recovery_delay_seconds: 0,
        model_price_overrides: BTreeMap::new(),
        detected_model_prices: BTreeMap::new(),
        resolved_model_prices: BTreeMap::new(),
        key_access: None,
        purchase_cost_micro_usd: None,
        api_equivalent: ApiEquivalentSummary::default(),
        secret_available: true,
        last_error_code: None,
        refresh_revision: None,
        catalog_issue: None,
        refresh_state: SourceRefreshState::default(),
        provider_stats: None,
    }
}

fn test_token_price(input: u64, output: u64) -> TokenPrice {
    TokenPrice {
        input,
        cache_read: Some(input / 10),
        cache_write_5m: None,
        cache_write_1h: None,
        output,
        flex: crate::pricing::TokenRateSet::EMPTY,
        priority: crate::pricing::TokenRateSet::EMPTY,
        above_200k: crate::pricing::LongContextRates::EMPTY,
        above_272k: crate::pricing::LongContextRates::EMPTY,
        ..Default::default()
    }
}

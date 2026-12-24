use super::super::{account_resources::project_account_scheduling_resources, current_time_ms};
use super::*;
use zenith_relay_core::providers::chatgpt::OAuthClientKind;
use zenith_relay_core::quota::AccountQuotaEvidence;
use zenith_relay_core::{CandidateQuotaReference, QUOTA_STALE_AFTER_MS};

#[test]
fn spending_projection_uses_current_subscription_evidence_and_drops_missing_dates() {
    use zenith_relay_core::quota::{Subscription, SubscriptionStatus};
    let (mut record, _) = connection("expiry-projection", OAuthClientKind::Codex);
    record.account.subscription = Subscription {
        plan_type: Some("plus".into()),
        active_until_ms: Some(86_400_100),
        status: SubscriptionStatus::Active,
        updated_at_ms: Some(100),
    };
    let project = |record: &LocalAccountRecord, now| {
        super::super::spending::account_spend_deadlines(std::slice::from_ref(record), now)
    };
    let deadlines = project(&record, 100);
    assert_eq!(deadlines[&record.account.id].weight(10_000, 100), 7);
    assert!(
        project(
            &record,
            101 + zenith_relay_core::providers::chatgpt::SUBSCRIPTION_REFRESH_INTERVAL_MS
        )
        .is_empty()
    );
    record.account.subscription.active_until_ms = Some(30 * 86_400_000);
    assert_eq!(
        project(&record, 100)[&record.account.id].weight(10_000, 100),
        1
    );
    record.account.subscription.active_until_ms = None;
    assert!(project(&record, 100).is_empty());
    assert!(super::super::spending::account_spend_deadlines(&[], 100).is_empty());
}
use crate::local_pool::{
    accounts::{credentials::StoredCodexCredentials, records::new_account_record},
    models::AccountRouteGroup,
    state::DesktopState,
};
use zenith_relay_core::{
    DefaultServiceTier,
    accounts::{AccountAuthMode, AccountAuthState, ReauthReason},
    providers::chatgpt::SiwcRegistration,
    quota::{
        AccountQuotaWindow, QuotaErrorState, QuotaSnapshot, QuotaWindow, QuotaWindowInput,
        QuotaWindowKind,
    },
};

fn connection(id: &str, kind: OAuthClientKind) -> (LocalAccountRecord, StoredCodexCredentials) {
    let registration = (kind == OAuthClientKind::Siwc).then(|| SiwcRegistration {
        client_id: "oaiapp_synthetic_reference".into(),
        host_id: "urn:uuid:synthetic-reference".into(),
        issuer: "https://auth.openai.com".into(),
        subject: "synthetic-reference-subject".into(),
        scopes: vec!["resource.invoke".into(), "chatgpt.tokens.use.direct".into()],
        earliest_refresh_at_ms: None,
        requires_reauthentication: false,
    });
    let credentials = StoredCodexCredentials::new(
        id,
        "synthetic-access".into(),
        Some("synthetic-refresh".into()),
        None,
        Some(current_time_ms() + 60_000),
        1,
        1,
        None,
        Some(registration.as_ref().map_or_else(
            || "synthetic-provider".into(),
            SiwcRegistration::identity_key,
        )),
        registration
            .as_ref()
            .map(|registration| registration.subject.clone()),
        None,
        Some("plus".into()),
        false,
    )
    .unwrap()
    .with_oauth_client_kind(kind)
    .with_siwc_registration(registration)
    .unwrap();
    let account = new_account_record(
        &credentials,
        AccountAuthMode::OAuth,
        vec!["gpt-test".into()],
        0,
        1,
    )
    .unwrap();
    (account, credentials)
}

fn fixture() -> (
    GatewaySettings,
    Vec<LocalAccountRecord>,
    HashMap<String, Option<AccountCredentialFacts>>,
) {
    let mut settings = GatewaySettings::default();
    let mut records = Vec::new();
    let mut credentials = HashMap::new();
    for (id, kind) in [
        ("siwc", OAuthClientKind::Siwc),
        ("bps", OAuthClientKind::ExcelBps),
        ("codex", OAuthClientKind::Codex),
    ] {
        let (record, secret) = connection(id, kind);
        credentials.insert(
            record.account.id.clone(),
            Some(AccountCredentialFacts::from_stored(&secret)),
        );
        records.push(record);
    }
    settings.account_routes = vec![AccountRouteGroup {
        account_ids: records.iter().map(|r| r.account.id.clone()).collect(),
        selected_account_id: records[0].account.id.clone(),
        notes_account_id: None,
    }];
    (settings, records, credentials)
}

#[test]
fn unavailable_executor_guards_only_the_selected_enabled_pool_account() {
    use super::super::account_resources::project_account_supply;
    let (settings, mut records, _) = fixture();
    for row in &mut records {
        row.account.in_pool = true;
        row.account.enabled = true;
    }
    let guards = |accounts: &[LocalAccountRecord], active| {
        let mut resources = Default::default();
        project_account_supply(&mut resources, &settings, accounts, |_| active);
        resources
    };
    let missing = guards(&records, false).unavailable_accounts;
    assert_eq!(missing.len(), 1);
    assert!(missing["siwc"].models.contains("gpt-test"));
    assert!(!missing["siwc"].enabled && !missing["siwc"].secret_available);
    let registered = guards(&records, true);
    assert!(registered.unavailable_accounts.is_empty());
    assert!(registered.configured_accounts.contains("siwc"));
    records[0].account.enabled = false;
    assert!(guards(&records, false).configured_accounts.is_empty());
    records[0].account.enabled = true;
    records[0].account.in_pool = false;
    assert!(guards(&records, false).configured_accounts.is_empty());
}

#[test]
fn a_plan_badge_alone_never_creates_ranking_evidence() {
    let (settings, mut records, credentials) = fixture();
    records[0].account.in_pool = true;
    records[0].account.subscription.plan_type = None;
    records[2].account.enabled = false;
    records[1].account.quota.error = Some(QuotaErrorState::new("quota_timeout", 90));
    for plan in [None, Some("plus"), Some("unknown")] {
        records[1].account.subscription.plan_type = plan.map(str::to_owned);
        assert!(
            !account_quota_references(&settings, &records, &credentials, 100).contains_key("siwc")
        );
    }
}

fn quota(remaining: f64, observed: u64) -> QuotaSnapshot {
    QuotaSnapshot {
        primary: Some(
            QuotaWindow::normalize(
                QuotaWindowInput {
                    kind: QuotaWindowKind::Primary,
                    available_percent: Some(remaining),
                    explicitly_full: None,
                    reset: None,
                    window_minutes: Some(300),
                    provider_cycle_id: None,
                    observed_at_ms: observed,
                },
                None,
            )
            .unwrap(),
        ),
        updated_at_ms: Some(observed),
        ..Default::default()
    }
}

fn account_quota_references(
    settings: &GatewaySettings,
    accounts: &[LocalAccountRecord],
    credentials: &HashMap<String, Option<AccountCredentialFacts>>,
    now_ms: u64,
) -> BTreeMap<String, CandidateQuotaReference> {
    project_account_scheduling_resources(settings, accounts, &[], Some(credentials), now_ms)
        .quota_references
}

#[test]
fn reference_prefers_fresh_bps_and_falls_back_to_codex() {
    let (settings, mut records, credentials) = fixture();
    records[1].account.quota = quota(0.0, 90);
    records[2].account.quota = quota(80.0, 95);
    let target = records[0].account.id.clone();
    let sources = account_quota_references(&settings, &records, &credentials, 100);
    assert_eq!(sources[&target].source_account_id, records[1].account.id);
    assert_eq!(sources[&target].remaining_basis_points, 0);
    assert!(sources[&target].block_when_exhausted);
    assert!(records[0].account.quota.primary.is_none());
    records[1].account.auth_state = AccountAuthState::RequiresReauth(ReauthReason::InvalidGrant);
    let sources = account_quota_references(&settings, &records, &credentials, 100);
    assert_eq!(sources[&target].source_account_id, records[2].account.id);
    assert_eq!(sources[&target].remaining_basis_points, 8_000);
    assert!(!sources[&target].block_when_exhausted);
}

#[test]
fn linked_quota_projection_preserves_reader_scope_and_inventory_ties() {
    let (mut settings, mut records, mut credentials) = fixture();
    records[1].account.quota = quota(30.0, 90);
    records[2].account.quota = quota(80.0, 95);
    for id in ["bps-later", "unlinked"] {
        let (mut record, secret) = connection(id, OAuthClientKind::ExcelBps);
        record.account.quota = quota(40.0, 90);
        credentials.insert(
            id.into(),
            Some(AccountCredentialFacts::from_stored(&secret)),
        );
        records.push(record);
    }
    // The saved group order is not the inventory order used to break a tie.
    settings.account_routes[0]
        .account_ids
        .insert(0, "bps-later".into());

    let projection =
        project_account_scheduling_resources(&settings, &records, &[], Some(&credentials), 100);
    let ranking = &projection.quota_references["siwc"];
    assert_eq!(ranking.source_account_id, "bps");
    assert_eq!(ranking.remaining_basis_points, 3_000);
    let limits = &projection.linked_quota_limit_readers["siwc"];
    assert_eq!(
        limits
            .iter()
            .map(|source| source.source_account_id.as_str())
            .collect::<Vec<_>>(),
        ["bps", "codex", "bps-later"]
    );
    assert_eq!(
        projection.linked_quota_limit_readers,
        account_quota_limit_references(&settings, &records, &credentials, 100)
    );
    assert_eq!(
        *limits,
        linked_quota_limit_readers(
            &settings.account_routes[0],
            &records[0],
            &records,
            &credentials,
            100,
        )
    );
}

#[test]
fn linked_cap_can_use_a_fresh_window_without_a_complete_ranking_reference() {
    let (settings, mut records, mut credentials) = fixture();
    for donor in &mut records[1..] {
        donor.account.quota = quota(82.0, 90);
        let mut weekly = donor.account.quota.primary.clone().unwrap();
        weekly.kind = QuotaWindowKind::Secondary;
        weekly.window_minutes = Some(10_080);
        if donor.account.id == "bps" {
            weekly.reset_at_ms = Some(110);
        }
        donor.account.quota.secondary = Some(weekly);
    }
    let caps = |records: &[LocalAccountRecord], credentials: &_, now| {
        let resources =
            project_account_scheduling_resources(&settings, records, &[], Some(credentials), now);
        let readers = resources
            .linked_quota_limit_readers
            .get("siwc")
            .map(Vec::as_slice)
            .unwrap_or_default();
        AccountQuotaEvidence::default()
            .resolve_for_limits(readers, now, QUOTA_STALE_AFTER_MS)
            .1
            .cloned()
    };
    assert_eq!(
        caps(&records, &credentials, 100).unwrap().source_account_id,
        "bps"
    );
    assert_eq!(
        caps(&records, &credentials, 110).unwrap().source_account_id,
        "codex"
    );

    credentials.insert("codex".into(), None);
    let linked = caps(&records, &credentials, 110).unwrap();
    assert_eq!(linked.source_account_id, "bps");
    assert!(
        linked
            .windows
            .confirmed_until(AccountQuotaWindow::FiveHours, 110, QUOTA_STALE_AFTER_MS)
            .is_some()
    );
    assert!(
        linked
            .windows
            .confirmed_until(AccountQuotaWindow::Week, 110, QUOTA_STALE_AFTER_MS)
            .is_none()
    );
    assert!(account_quota_references(&settings, &records, &credentials, 110).is_empty());
    records[0].account.quota = quota(0.0, 100);
    assert!(caps(&records, &credentials, 110).is_none());
}

#[test]
fn selected_connection_inherits_only_fresh_verified_linked_deadline() {
    use zenith_relay_core::quota::{Subscription, SubscriptionStatus};
    let (settings, mut records, credentials) = fixture();
    records[0].account.subscription = Subscription {
        plan_type: Some("chatgpt_plus".into()),
        ..Default::default()
    };
    records[1].account.quota = quota(80.0, 95);
    records[1].account.subscription = Subscription {
        plan_type: Some("plus".into()),
        status: SubscriptionStatus::Active,
        active_until_ms: Some(100 + 2 * 86_400_000),
        updated_at_ms: Some(95),
    };
    let project = |rows: &[LocalAccountRecord]| {
        project_account_scheduling_resources(&settings, rows, &[], Some(&credentials), 100)
    };
    let resources = project(&records);
    let deadline = resources.spend_deadlines["siwc"];
    assert_eq!(deadline.expiry_group(100), Some(0));
    assert!(records[0].account.subscription.active_until_ms.is_none());
    let until = resources.quota_references["siwc"].valid_until_ms.unwrap();
    assert!(deadline.expiry_group(until - 1).is_some());
    assert!(deadline.expiry_group(until).is_none());
    for status in [SubscriptionStatus::Expired, SubscriptionStatus::Forbidden] {
        records[0].account.subscription.status = status;
        assert!(!project(&records).spend_deadlines.contains_key("siwc"));
    }
    for plan in ["free", "pro"] {
        records[0].account.subscription = Subscription {
            plan_type: Some(plan.into()),
            ..Default::default()
        };
        assert!(!project(&records).spend_deadlines.contains_key("siwc"));
    }
}

#[test]
fn linked_excel_expiry_priority_still_requires_a_fresh_quota_window() {
    use zenith_relay_core::quota::{Subscription, SubscriptionStatus};
    let (settings, mut records, credentials) = fixture();
    let now = 3_600_000;
    records[0].account.subscription = Subscription::default();
    records[1].account.quota = quota(80.0, now);
    records[1].account.subscription = Subscription {
        plan_type: Some("plus".into()),
        status: SubscriptionStatus::Active,
        active_until_ms: Some(now + 2 * 86_400_000),
        updated_at_ms: Some(1),
    };
    let project = |at| {
        project_account_scheduling_resources(&settings, &records, &[], Some(&credentials), at)
            .spend_deadlines
            .get("siwc")
            .copied()
    };
    assert!(project(now).is_some());
    assert!(project(now + QUOTA_STALE_AFTER_MS + 1).is_none());
}

#[test]
fn linked_reset_budget_follows_current_rule_and_full_ledger_freshness() {
    use zenith_relay_core::{
        automations::{
            AccountSelector, WakeExecutionPolicy, WakeModelPolicy, WakeTask, WakeTrigger,
        },
        quota::{Subscription, SubscriptionStatus},
    };
    let (settings, mut records, credentials) = fixture();
    records[0].account.in_pool = true;
    records[0].account.subscription = Subscription::default();
    records[1].account.quota = quota(80.0, 95);
    records[1].account.quota.secondary = records[1].account.quota.primary.clone();
    records[1].account.quota.secondary.as_mut().unwrap().kind = QuotaWindowKind::Secondary;
    records[1].account.quota.reset_credits_available = Some(2);
    records[1].account.quota.provider_credits_observed_at_ms = Some(95);
    records[1].account.subscription = Subscription {
        plan_type: Some("plus".into()),
        status: SubscriptionStatus::Active,
        active_until_ms: Some(100 + 2 * 86_400_000),
        updated_at_ms: Some(95),
    };
    let mut wake_tasks = [WakeTask {
        id: "synthetic-linked-reset".into(),
        enabled: true,
        account_selector: AccountSelector::AccountIds([records[0].account.id.clone()].into()),
        window_kinds: [QuotaWindowKind::Secondary].into(),
        model_policy: WakeModelPolicy::LightestSupported,
        trigger: WakeTrigger::Weekly,
        weekly_reset_remaining_basis_points: None,
        fallback_schedule: None,
        execution_policy: WakeExecutionPolicy::Automatic,
        jitter_seconds: 0,
        max_attempts_per_cycle: 1,
        created_at_ms: 1,
        updated_at_ms: 1,
    }];
    for degraded in [false, true] {
        for record in &mut records {
            record.account.health = if degraded {
                zenith_relay_core::accounts::AccountHealthState::Degraded
            } else {
                zenith_relay_core::accounts::AccountHealthState::Healthy
            };
            record.account.last_error_code = degraded.then(|| "upstream_route_degraded".into());
        }
        for enabled in [true, false] {
            wake_tasks[0].enabled = enabled;
            let resources = project_account_scheduling_resources(
                &settings,
                &records,
                &wake_tasks,
                Some(&credentials),
                100,
            );
            assert_eq!(resources.quota_references["siwc"].source_account_id, "bps");
            assert_eq!(
                resources.spend_deadlines["siwc"]
                    .reset_credits
                    .map(|budget| budget.count),
                enabled.then_some(2)
            );
        }
    }
    wake_tasks[0].enabled = true;
    records[1].account.quota.provider_credits_observed_at_ms = None;
    let resources = project_account_scheduling_resources(
        &settings,
        &records,
        &wake_tasks,
        Some(&credentials),
        100,
    );
    assert!(resources.spend_deadlines["siwc"].reset_credits.is_none());

    let unavailable =
        project_account_scheduling_resources(&settings, &records, &wake_tasks, None, 100);
    assert!(unavailable.quota_references.is_empty());
    assert!(!unavailable.spend_deadlines.contains_key("siwc"));
    assert_eq!(
        unavailable.spend_deadlines["bps"],
        resources.spend_deadlines["bps"]
    );
}

#[test]
fn quota_refresh_uses_a_linked_reader_even_before_counters_are_known() {
    use crate::local_pool::accounts::quota_refresh::inventory_quota_source;
    let (mut settings, mut records, mut credentials) = fixture();
    let before = records.clone();
    assert_eq!(
        inventory_quota_source(&settings, &records, &credentials, "siwc", 100),
        "bps"
    );
    assert_eq!(records, before);
    records[2].account.quota = quota(80.0, 95);
    assert_eq!(
        inventory_quota_source(&settings, &records, &credentials, "siwc", 100),
        "bps"
    );
    assert_eq!(
        inventory_quota_source(&settings, &records, &credentials, "bps", 100),
        "bps"
    );
    let bps = credentials.get_mut("bps").unwrap().as_mut().unwrap();
    bps.has_refresh_token = false;
    bps.expires_at_ms = Some(100);
    assert_eq!(
        inventory_quota_source(&settings, &records, &credentials, "siwc", 100),
        "codex"
    );
    records[2].account.auth_state = AccountAuthState::RequiresReauth(ReauthReason::InvalidGrant);
    credentials.insert("bps".into(), None);
    assert_eq!(
        inventory_quota_source(&settings, &records, &credentials, "siwc", 100),
        "siwc"
    );
    settings.account_routes.clear();
    records[2].account.auth_state = AccountAuthState::Active;
    assert_eq!(
        inventory_quota_source(&settings, &records, &credentials, "siwc", 100),
        "siwc"
    );
}

#[test]
fn a_failed_linked_reader_can_refresh_but_cannot_rank_the_siwc_route() {
    use crate::local_pool::accounts::quota_refresh::inventory_quota_source;
    let (settings, mut records, mut credentials) = fixture();
    records[1].account.quota = quota(0.0, 95);
    records[1].account.quota.error = Some(QuotaErrorState::new("quota_timeout", 96));
    records[2].account.quota = quota(80.0, 95);

    assert_eq!(
        inventory_quota_source(&settings, &records, &credentials, "siwc", 100),
        "bps",
    );
    assert_eq!(
        account_quota_references(&settings, &records, &credentials, 100)["siwc"].source_account_id,
        "codex",
    );

    records[1].account.auth_state = AccountAuthState::RequiresReauth(ReauthReason::InvalidGrant);
    let codex = credentials.get_mut("codex").unwrap().as_mut().unwrap();
    codex.has_oauth = false;
    codex.agent_identity = true;
    assert_eq!(
        inventory_quota_source(&settings, &records, &credentials, "siwc", 100),
        "codex",
    );
    assert!(account_quota_references(&settings, &records, &credentials, 100).is_empty());
}

#[test]
fn reference_preserves_own_zero_limits_and_group_selection() {
    let (mut settings, mut records, credentials) = fixture();
    records[1].account.quota = quota(97.0, 90);
    records[0].account.quota = quota(0.0, 100);
    assert!(account_quota_references(&settings, &records, &credentials, 100).is_empty());
    records[0].account.quota = QuotaSnapshot {
        limit_reached: true,
        ..Default::default()
    };
    assert!(account_quota_references(&settings, &records, &credentials, 100).is_empty());
    records[0].account.quota = QuotaSnapshot::default();
    settings.account_routes[0].selected_account_id = records[1].account.id.clone();
    assert!(account_quota_references(&settings, &records, &credentials, 100).is_empty());
    settings.account_routes.clear();
    assert!(account_quota_references(&settings, &records, &credentials, 100).is_empty());
}

#[test]
fn reference_requires_fresh_complete_windows_and_usable_source() {
    let (settings, records, credentials) = fixture();
    for case in 0..10 {
        let mut records = records.clone();
        let mut credentials = credentials.clone();
        records[1].account.quota = quota(97.0, 90);
        let donor = &mut records[1];
        match case {
            0 => donor.account.quota.primary.as_mut().unwrap().observed_at_ms = 101,
            1 => donor.account.quota.primary.as_mut().unwrap().reset_at_ms = Some(100),
            2 => donor.account.subscription.active_until_ms = Some(100),
            3 => {
                donor.account.auth_state =
                    AccountAuthState::RequiresReauth(ReauthReason::InvalidGrant)
            }
            4 => donor.account.enabled = false,
            5 => {
                credentials.insert(donor.account.id.clone(), None);
            }
            6 => {
                donor
                    .account
                    .quota
                    .primary
                    .as_mut()
                    .unwrap()
                    .available_basis_points = None
            }
            7 => donor.account.quota.primary.as_mut().unwrap().observed_at_ms = 0,
            8 => {
                let facts = credentials
                    .get_mut(&donor.account.id)
                    .unwrap()
                    .as_mut()
                    .unwrap();
                facts.has_refresh_token = false;
                facts.expires_at_ms = Some(100);
            }
            _ => donor.account.quota.error = Some(QuotaErrorState::new("synthetic_failure", 100)),
        }
        assert!(
            account_quota_references(&settings, &records, &credentials, 100).is_empty(),
            "case {case}"
        );
    }
}

#[test]
fn linked_ranking_and_caps_agree_at_the_observation_and_reset_boundaries() {
    let (settings, mut records, credentials) = fixture();
    let observed = 90;
    let stale_at = observed + QUOTA_STALE_AFTER_MS + 1;
    for (reset, deadline) in [(None, stale_at), (Some(110), 110)] {
        let mut quota = quota(97.0, observed);
        quota.primary.as_mut().unwrap().reset_at_ms = reset;
        records[1].account.quota = quota;
        for now in [deadline - 1, deadline] {
            let projected = project_account_scheduling_resources(
                &settings,
                &records,
                &[],
                Some(&credentials),
                now,
            );
            let expected = (now < deadline).then_some(deadline);
            assert_eq!(
                projected
                    .quota_references
                    .get("siwc")
                    .and_then(|r| r.valid_until_ms),
                expected
            );
            let readers = projected
                .linked_quota_limit_readers
                .get("siwc")
                .map_or(&[][..], Vec::as_slice);
            let (_, reader) = AccountQuotaEvidence::default().resolve_for_limits(
                readers,
                now,
                QUOTA_STALE_AFTER_MS,
            );
            assert_eq!(
                reader.and_then(|r| r.windows.confirmed_until(
                    AccountQuotaWindow::FiveHours,
                    now,
                    QUOTA_STALE_AFTER_MS
                )),
                expected
            );
        }
    }
}

#[test]
fn linked_bps_weekly_zero_survives_an_unrelated_reset_or_unknown_window() {
    let (settings, mut records, credentials) = fixture();
    let mut exhausted = quota(0.0, 90).primary.unwrap();
    exhausted.kind = QuotaWindowKind::Secondary;
    exhausted.window_minutes = Some(10_080);
    exhausted.reset_at_ms = Some(200);
    records[1].account.quota = quota(97.0, 90);
    records[1].account.quota.secondary = Some(exhausted);
    let short = records[1].account.quota.primary.as_mut().unwrap();
    short.reset_at_ms = Some(99);
    short.available_basis_points = None;
    let references = account_quota_references(&settings, &records, &credentials, 100);
    assert_eq!(references["siwc"].remaining_basis_points, 0);
    assert_eq!(references["siwc"].valid_until_ms, Some(200));
    assert_eq!(references["siwc"].expected_reset_at_ms, Some(200));
    assert!(account_quota_references(&settings, &records, &credentials, 200).is_empty());
}

#[test]
fn linked_bps_forecast_waits_for_every_exhausted_window_without_extending_freshness() {
    let (settings, mut records, credentials) = fixture();
    let short_reset = 300_000;
    let weekly_reset = 604_800_000;
    records[1].account.quota = quota(0.0, 90);
    let windows = &mut records[1].account.quota;
    let short = windows.primary.as_mut().unwrap();
    short.reset_at_ms = Some(short_reset);
    let mut weekly = short.clone();
    weekly.kind = QuotaWindowKind::Secondary;
    weekly.window_minutes = Some(10_080);
    weekly.reset_at_ms = Some(weekly_reset);
    windows.secondary = Some(weekly);

    let references = account_quota_references(&settings, &records, &credentials, 100);
    let freshness_deadline = Some(90 + QUOTA_STALE_AFTER_MS + 1);
    assert_eq!(references["siwc"].valid_until_ms, freshness_deadline);
    assert_eq!(references["siwc"].expected_reset_at_ms, Some(weekly_reset));

    records[1]
        .account
        .quota
        .secondary
        .as_mut()
        .unwrap()
        .reset_at_ms = None;
    let unknown = account_quota_references(&settings, &records, &credentials, 100);
    assert_eq!(unknown["siwc"].valid_until_ms, freshness_deadline);
    assert_eq!(unknown["siwc"].expected_reset_at_ms, None);
}

#[test]
fn only_a_dated_bps_limit_can_confirm_exhaustion_without_counters() {
    let (settings, mut records, credentials) = fixture();
    records[1].account.quota.limit_reached = true;
    for observed in [None, Some(0), Some(101)] {
        records[1].account.quota.updated_at_ms = observed;
        assert!(account_quota_references(&settings, &records, &credentials, 100).is_empty());
    }
    records[1].account.quota.updated_at_ms = Some(90);
    let references = account_quota_references(&settings, &records, &credentials, 100);
    assert_eq!(references["siwc"].remaining_basis_points, 0);
    assert!(references["siwc"].block_when_exhausted);
    assert_eq!(references["siwc"].expected_reset_at_ms, None);
    let deadline = 90 + QUOTA_STALE_AFTER_MS + 1;
    assert_eq!(references["siwc"].valid_until_ms, Some(deadline));
    assert!(account_quota_references(&settings, &records, &credentials, deadline).is_empty());
}

#[test]
fn siwc_reset_times_and_fast_quota_do_not_replace_ordinary_counters() {
    use zenith_relay_core::quota::SupplementalQuotaWindow;

    let (settings, mut records, credentials) = fixture();
    records[1].account.quota = quota(0.0, 100);
    let mut fast = quota(80.0, 100).primary.unwrap();
    fast.reset_at_ms = Some(200);
    let mut timer = fast.clone();
    timer.available_basis_points = None;
    records[0].account.quota = QuotaSnapshot {
        primary: Some(timer),
        supplemental: vec![SupplementalQuotaWindow {
            id: "fast:primary".into(),
            label: "Fast".into(),
            service_tier: Some(DefaultServiceTier::Fast),
            window: fast,
        }],
        updated_at_ms: Some(100),
        ..Default::default()
    };
    let references = account_quota_references(&settings, &records, &credentials, 100);
    assert_eq!(references["siwc"].remaining_basis_points, 0);
    records[0].account.quota.supplemental[0].service_tier = Some(DefaultServiceTier::Standard);
    assert!(account_quota_references(&settings, &records, &credentials, 100).is_empty());
}

#[tokio::test]
async fn inactive_reference_refresh_updates_siwc_without_replacing_runtime() {
    use crate::local_pool::{
        accounts::{
            NativeSecretBackend,
            credentials::CredentialStore,
            refresh_observations::{AccountRefreshScope, RefreshReadKind, record_read_error},
        },
        commands::{account_routes::detach_account_route, state::build_local_runtime_state},
        error::{ErrorCode, LocalPoolError},
        runtime::{
            runtime_from_store, sync_account_scheduling_resources,
            sync_refreshed_account_or_rollback,
        },
        store::secret_store,
    };
    use std::sync::Arc;

    for kind in [OAuthClientKind::Codex, OAuthClientKind::ExcelBps] {
        let id = uuid::Uuid::new_v4().simple().to_string();
        let root = crate::files::test_temp_root("quota-reference");
        let state = DesktopState::open(root.clone()).unwrap();
        let credentials = CredentialStore::from_backend(NativeSecretBackend);
        let (mut selected, selected_secret) =
            connection(&format!("siwc-{id}"), OAuthClientKind::Siwc);
        let (mut donor, donor_secret) = connection(&format!("donor-{id}"), kind);
        selected.account.in_pool = true;
        donor.account.quota = quota(97.0, current_time_ms());
        credentials.save(&selected_secret).unwrap();
        credentials.save(&donor_secret).unwrap();
        {
            let mut store = state.store().unwrap();
            store.upsert_account(selected.clone()).unwrap();
            store.upsert_account(donor.clone()).unwrap();
            let mut settings = store.gateway().clone();
            settings.account_routes = vec![AccountRouteGroup {
                account_ids: vec![selected.account.id.clone(), donor.account.id.clone()],
                selected_account_id: selected.account.id.clone(),
                notes_account_id: None,
            }];
            store.replace_gateway(settings).unwrap();
        }
        let runtime = runtime_from_store(&state).await.unwrap();
        let assert_member = |waits: bool, headroom: Option<u64>| {
            let candidate = runtime
                .candidate_runtime_order()
                .into_iter()
                .find(|candidate| candidate.candidate_id == selected.account.id)
                .unwrap();
            assert_eq!(candidate.available, !waits);
            assert_eq!(candidate.quota_wait, waits);
            assert_eq!(candidate.linked_quota_wait, waits);
            assert_eq!(
                candidate
                    .resource_headroom
                    .unwrap()
                    .quota_remaining_basis_points,
                headroom
            );
        };
        assert_member(false, Some(9_700));
        state.gateway.start(runtime.clone(), 0).await.unwrap();
        let scope = AccountRefreshScope::capture(&state, &donor.account.id)
            .await
            .unwrap();
        record_read_error(
            &state,
            &scope,
            RefreshReadKind::Quota,
            &LocalPoolError::new(
                ErrorCode::GatewayUnavailable,
                "synthetic quota read failure",
            ),
        )
        .await;
        assert_member(false, None);
        for (remaining, auth) in [
            (20.0, AccountAuthState::Active),
            (0.0, AccountAuthState::Active),
            (
                0.0,
                AccountAuthState::RequiresReauth(ReauthReason::InvalidGrant),
            ),
            (80.0, AccountAuthState::Active),
        ] {
            let previous = donor.clone();
            donor.account.quota = quota(remaining, current_time_ms());
            donor.account.auth_state = auth;
            state
                .store()
                .unwrap()
                .upsert_account(donor.clone())
                .unwrap();
            sync_refreshed_account_or_rollback(&state, previous, donor.clone(), false)
                .await
                .unwrap();
            assert!(Arc::ptr_eq(
                &runtime,
                &state.gateway.runtime().await.unwrap()
            ));
            assert_member(
                kind == OAuthClientKind::ExcelBps
                    && remaining == 0.0
                    && auth == AccountAuthState::Active,
                (remaining > 0.0).then_some((remaining * 100.0) as u64),
            );
        }
        assert!(!runtime.remove_candidate(&donor.account.id));
        assert_member(false, None);
        {
            let mut store = state.store().unwrap();
            selected
                .quota_limits
                .set_basis_points(AccountQuotaWindow::FiveHours, 5_000)
                .unwrap();
            store.upsert_account(selected.clone()).unwrap();
            sync_account_scheduling_resources(&state, &runtime, &store).unwrap();
        }
        assert_member(false, Some(8_000));
        let snapshot = build_local_runtime_state(&state).await.unwrap();
        let reader = snapshot
            .accounts
            .iter()
            .find(|summary| summary.id == donor.account.id)
            .unwrap();
        assert!(reader.route_inactive && reader.linked_metadata_eligible);
        assert_eq!(
            serde_json::to_value(reader).unwrap()["linkedMetadataEligible"],
            true
        );
        let card = snapshot
            .accounts
            .iter()
            .find(|summary| summary.id == selected.account.id)
            .unwrap();
        let card_id = card.route_group_id.as_deref().unwrap();
        assert_ne!(card_id, selected.account.id);
        assert_eq!(reader.route_group_id.as_deref(), Some(card_id));
        assert!(!card.linked_metadata_eligible);
        assert_eq!(
            card.quota_limit_source_account_id.as_deref(),
            Some(donor.account.id.as_str())
        );
        let [control] = card.quota_limit_controls.as_slice() else {
            panic!("expected one 5h quota limit");
        };
        assert_eq!(control.window, AccountQuotaWindow::FiveHours);
        assert_eq!(control.basis_points, 5_000);
        assert_eq!(control.slot, Some(QuotaWindowKind::Primary));
        assert!(control.confirmed_until_ms.is_some());
        detach_account_route(&state, &selected.account.id, &donor.account.id)
            .await
            .unwrap();
        let detached = build_local_runtime_state(&state).await.unwrap();
        for account in &detached.accounts {
            assert_eq!(
                account.route_group_id.as_deref() == Some(card_id),
                account.id == selected.account.id
            );
        }
        assert!(
            detached
                .accounts
                .iter()
                .all(|account| !account.linked_metadata_eligible)
        );
        let member = runtime
            .candidate_runtime_order()
            .into_iter()
            .find(|candidate| candidate.candidate_id == selected.account.id)
            .unwrap();
        assert!(!member.available);
        assert!(member.quota_wait);
        assert!(!member.linked_quota_wait);
        assert!(Arc::ptr_eq(
            &runtime,
            &state.gateway.runtime().await.unwrap()
        ));
        assert!(
            state
                .store()
                .unwrap()
                .account(&selected.account.id)
                .unwrap()
                .account
                .quota
                .primary
                .is_none()
        );
        let key = state
            .store()
            .unwrap()
            .keys()
            .iter()
            .find(|key| key.system)
            .unwrap()
            .secret_ref
            .clone();
        state.gateway.stop().await;
        credentials.delete(&selected.account.id).unwrap();
        credentials.delete(&donor.account.id).unwrap();
        secret_store::delete(&key).unwrap();
        drop(runtime);
        drop(state);
        std::fs::remove_dir_all(root).unwrap();
    }
}

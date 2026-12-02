//! Quota job finalization. Only the owning read schedules wake/reset work;
//! followers and canceled UI requests cannot repeat side effects.
use crate::local_pool::{
    accounts::{
        pool_resources::{linked_credential_facts, weekly_reset_member, weekly_reset_targets},
        quota_refresh::{
            AccountQuotaOutcome, AccountQuotaRefreshResponse, read_account_quota_once,
        },
        refresh_observations::AccountRefreshScope,
        reset_credits::{ResetAttempt, ResetOrigin, consume_reset_credit_when},
        wake::{fresh_full_primary, wake_member, wake_quota_reader},
    },
    background::codex_wake_policy,
    error::{ErrorCode, LocalPoolError, Result},
    models::LocalAccountRecord,
    runtime::current_time_ms,
    state::{AccountCredentialFacts, DesktopState},
    store::{AccountRefreshFence, LocalPoolStore},
};
use std::collections::HashMap;
use zenith_relay_core::{
    automations::{
        WakeTrigger, reset_policy,
        reset_resources::{
            ResetTarget, WeeklyResetMode, fresh_weekly_reset_window, subscription_allows_reset,
            weekly_reset_mode, weekly_reset_window,
        },
    },
    providers::chatgpt::{CodexQuotaClient, SUBSCRIPTION_REFRESH_INTERVAL_MS},
    quota::{QuotaSpendDeadline, QuotaTransition, QuotaWindow, QuotaWindowKind},
    scheduler::refresh::{RefreshIdentity, RefreshKind, recently_active},
};

#[cfg(test)]
mod reserve_tests;
mod weekly_threshold;

pub(super) fn evaluate_updated_transitions(
    state: &DesktopState,
    response: &AccountQuotaRefreshResponse,
) -> Result<()> {
    evaluate_wake_observation(state, response, |store, reader| {
        linked_credential_facts(state, store, [reader])
    })
}

fn evaluate_wake_observation(
    state: &DesktopState,
    response: &AccountQuotaRefreshResponse,
    credentials_for_group: impl FnOnce(
        &LocalPoolStore,
        &str,
    ) -> Result<HashMap<String, Option<AccountCredentialFacts>>>,
) -> Result<()> {
    let now_ms = current_time_ms();
    let Some(transition) = primary_full_transition(response, now_ms) else {
        return Ok(());
    };
    let reader_id = response.account.account.id.as_str();
    let (member, reader, tasks) = {
        let store = state.store()?;
        let Some(member) = wake_member(&store, reader_id) else {
            return Ok(());
        };
        let tasks: Vec<_> = store
            .automations()
            .tasks
            .iter()
            .filter(|task| {
                task.enabled
                    && task.trigger == WakeTrigger::QuotaFull
                    && task.account_selector.matches(&member.account)
            })
            .cloned()
            .collect();
        if tasks.is_empty() {
            return Ok(());
        }
        let credentials = if store.gateway().account_route_group(reader_id).is_some() {
            credentials_for_group(&store, reader_id)?
        } else {
            HashMap::new()
        };
        let Some(reader) =
            wake_quota_reader(&store, member, &credentials, now_ms).filter(|reader| {
                reader.account.id == reader_id
                    && reader.account.quota == response.account.account.quota
            })
        else {
            return Ok(());
        };
        (member.clone(), reader.account.clone(), tasks)
    };
    let capabilities = CodexQuotaClient::new()
        .map_err(|failure| LocalPoolError::new(ErrorCode::InvalidState, failure.code))?
        .capabilities();
    let policy = codex_wake_policy(&member, &capabilities);
    for task in &tasks {
        state.evaluate_wake_quota(task, &member.account, &reader, &transition, &policy, now_ms)?;
    }
    Ok(())
}

fn primary_full_transition(
    response: &AccountQuotaRefreshResponse,
    now_ms: u64,
) -> Option<QuotaTransition> {
    let AccountQuotaOutcome::Updated { transitions, .. } = &response.quota else {
        return None;
    };
    let window = fresh_full_primary(&response.account.account, now_ms)?;
    let fingerprint = window
        .full_transition_fingerprint
        .as_ref()
        .filter(|fingerprint| !fingerprint.trim().is_empty())?;
    // A newly enabled rule can recover an idle window without a new edge.
    Some(
        transitions
            .iter()
            .find(|transition| {
                transition.window_kind == QuotaWindowKind::Primary
                    && &transition.fingerprint == fingerprint
            })
            .cloned()
            .unwrap_or_else(|| QuotaTransition {
                window_kind: QuotaWindowKind::Primary,
                fingerprint: fingerprint.clone(),
                transitioned_at_ms: window
                    .reset_at_ms
                    .filter(|reset| *reset <= window.observed_at_ms)
                    .or_else(|| {
                        window
                            .window_start_ms
                            .filter(|start| *start <= window.observed_at_ms)
                    })
                    .unwrap_or(window.observed_at_ms),
            }),
    )
}

pub(super) async fn evaluate_weekly_exhaustions(
    state: &DesktopState,
    response: &AccountQuotaRefreshResponse,
    fence: &AccountRefreshFence,
) -> Result<Option<AccountQuotaRefreshResponse>> {
    let now_ms = current_time_ms();
    let account = &response.account.account;
    if !matches!(response.quota, AccountQuotaOutcome::Updated { .. })
        || fresh_weekly_reset_window(&account.quota, now_ms).is_none()
    {
        return Ok(None);
    }
    weekly_threshold::confirm_redemption(state, response, fence)?;
    let (mode, member_fence) = {
        let store = state.store()?;
        let tasks = &store.automations().tasks;
        if tasks.is_empty() {
            return Ok(None);
        }
        store.ensure_account_refresh_current(fence)?;
        let credentials = linked_credential_facts(state, &store, [fence.account_id.as_str()])?;
        let Some(ResetTarget { reader, selected }) =
            current_weekly_reset_target(&store, response, &fence.account_id, &credentials)
        else {
            return Ok(None);
        };
        let Some(mode) = weekly_reset_mode(tasks, reader, selected) else {
            return Ok(None);
        };
        (mode, store.account_refresh_fence(&selected.account.id)?)
    };
    match mode {
        WeeklyResetMode::Threshold => {
            weekly_threshold::evaluate(state, response, fence, &member_fence).await
        }
        WeeklyResetMode::Reserve => {
            evaluate_weekly_reserve(state, response, fence, &member_fence, now_ms).await
        }
    }
}

async fn evaluate_weekly_reserve(
    state: &DesktopState,
    response: &AccountQuotaRefreshResponse,
    fence: &AccountRefreshFence,
    member_fence: &AccountRefreshFence,
    now_ms: u64,
) -> Result<Option<AccountQuotaRefreshResponse>> {
    let account = &response.account.account;
    if account.quota.reset_credits_available == Some(0)
        || !subscription_allows_reset(&account.subscription, now_ms)
    {
        return Ok(None);
    }
    let Some(fingerprint) = weekly_exhaustion_fingerprint(response, now_ms) else {
        return Ok(None);
    };
    // Hold only the reset coordinator across redemption and verification.
    // Other quota jobs and all request execution remain independent.
    let _reset = state.reset_redemption_guard().await;
    if state.weekly_reset_was_applied(&account.id, &fingerprint)? {
        return Ok(None);
    }
    {
        let now_ms = current_time_ms();
        let store = state.store()?;
        if current_reserve_reader(state, &store, response, fence, member_fence, now_ms)?.is_none() {
            return Ok(None);
        }
    }
    let attempt = ResetAttempt::new(ResetOrigin::WeeklyReserve(&account.quota));
    let redeemed = consume_reset_credit_when(
        state,
        fence,
        Some(&fingerprint),
        &attempt,
        |expiry| async move {
            let now_ms = current_time_ms();
            let subscription_deadline = {
                let store = state.store()?;
                let Some(reader) =
                    current_reserve_reader(state, &store, response, fence, member_fence, now_ms)?
                else {
                    return Ok(false);
                };
                QuotaSpendDeadline::from_subscription(
                    &reader.account.subscription,
                    now_ms,
                    SUBSCRIPTION_REFRESH_INTERVAL_MS,
                )
            };
            let ordinary_capacity = state.gateway.runtime().await.and_then(|runtime| {
                runtime.ordinary_quota_alternative_available(&member_fence.account_id, now_ms)
            });
            let cadence = RefreshKind::Quota
                .interval_ms(recently_active(account.last_used_at_ms, now_ms))
                .expect("quota reads have a periodic cadence");
            let next_check_at_ms = now_ms.saturating_add(
                super::reset_due_delay(account, &response.quota, now_ms)
                    .unwrap_or(cadence)
                    .min(cadence),
            );
            let natural_reset = account.quota.secondary.as_ref().and_then(|w| w.reset_at_ms);
            Ok(reset_policy::should_redeem(
                ordinary_capacity,
                natural_reset,
                expiry,
                subscription_deadline,
                next_check_at_ms,
                now_ms,
            ))
        },
    )
    .await;
    if !redeemed.is_ok_and(|redeemed| redeemed) {
        return Ok(None);
    }
    verify_automatic_weekly_reset(state, fence, &attempt).await
}

async fn verify_automatic_weekly_reset(
    state: &DesktopState,
    fence: &AccountRefreshFence,
    attempt: &ResetAttempt<'_>,
) -> Result<Option<AccountQuotaRefreshResponse>> {
    let verification = async {
        let scope = AccountRefreshScope::capture(state, &fence.account_id).await?;
        if scope.fence != *fence {
            return Ok(None);
        }
        read_account_quota_once(state, &scope, false)
            .await
            .map(Some)
    }
    .await;
    attempt.record_verification(
        &fence.account_id,
        verification.as_ref().ok().and_then(Option::as_ref),
    );
    verification
}

fn current_weekly_reset_target<'a>(
    store: &'a LocalPoolStore,
    response: &AccountQuotaRefreshResponse,
    reader_id: &str,
    credentials: &HashMap<String, Option<AccountCredentialFacts>>,
) -> Option<ResetTarget<'a, LocalAccountRecord>> {
    let reader = store.account(reader_id)?;
    if reader.account.quota != response.account.account.quota {
        return None;
    }
    let selected = weekly_reset_member(store.gateway(), store.accounts(), reader, credentials)?;
    Some(ResetTarget { reader, selected })
}

fn recheck_weekly_reset_target<'a>(
    state: &DesktopState,
    store: &'a LocalPoolStore,
    response: &AccountQuotaRefreshResponse,
    fence: &AccountRefreshFence,
    member_fence: &AccountRefreshFence,
) -> Result<Option<ResetTarget<'a, LocalAccountRecord>>> {
    store.ensure_account_refresh_current(fence)?;
    store.ensure_account_refresh_current(member_fence)?;
    let reader_id = fence.account_id.as_str();
    let credentials = linked_credential_facts(state, store, [reader_id])?;
    let target = current_weekly_reset_target(store, response, reader_id, &credentials);
    Ok(target.filter(|target| {
        target.selected.account.id == member_fence.account_id
            && !weekly_threshold::has_pending_confirmation(
                store.automations(),
                store.accounts(),
                store.gateway(),
                reader_id,
            )
    }))
}

fn current_reserve_reader<'a>(
    state: &DesktopState,
    store: &'a LocalPoolStore,
    response: &AccountQuotaRefreshResponse,
    fence: &AccountRefreshFence,
    member_fence: &AccountRefreshFence,
    now_ms: u64,
) -> Result<Option<&'a LocalAccountRecord>> {
    let Some(ResetTarget { reader, selected }) =
        recheck_weekly_reset_target(state, store, response, fence, member_fence)?
    else {
        return Ok(None);
    };
    let eligible = subscription_allows_reset(&reader.account.subscription, now_ms)
        && fresh_weekly_exhaustion(response, now_ms).is_some()
        && weekly_reset_mode(&store.automations().tasks, reader, selected)
            == Some(WeeklyResetMode::Reserve);
    Ok(eligible.then_some(reader))
}

pub(super) fn schedule_weekly_reserve_checks(
    state: &DesktopState,
    response: &AccountQuotaRefreshResponse,
) -> Result<()> {
    for identity in weekly_reserve_targets(state, response)? {
        state.refresh.mark_dirty(&identity, RefreshKind::Quota);
    }
    Ok(())
}

fn weekly_reserve_targets(
    state: &DesktopState,
    response: &AccountQuotaRefreshResponse,
) -> Result<Vec<RefreshIdentity>> {
    if response.quota.exhaustion_transitions().is_empty() {
        return Ok(Vec::new());
    }
    let store = state.store()?;
    let tasks = &store.automations().tasks;
    if tasks.is_empty() {
        return Ok(Vec::new());
    }
    let credentials = state.cached_account_credential_facts(store.accounts())?;
    let mut identities = Vec::new();
    let now_ms = current_time_ms();
    for ResetTarget { reader, selected } in
        weekly_reset_targets(store.gateway(), store.accounts(), &credentials)
    {
        let account = &reader.account;
        if account.id == response.account.account.id
            || account.quota.reset_credits_available == Some(0)
            || !subscription_allows_reset(&account.subscription, now_ms)
            || !weekly_reset_window(&account.quota, now_ms).is_some_and(is_weekly_exhausted)
        {
            continue;
        }
        if weekly_reset_mode(tasks, reader, selected) == Some(WeeklyResetMode::Reserve) {
            let fence = store.account_refresh_fence(&account.id)?;
            identities.push(fence.identity());
        }
    }
    Ok(identities)
}

fn is_weekly_exhausted(window: &QuotaWindow) -> bool {
    window.is_exhausted() && window.explicitly_full != Some(true)
}

fn fresh_weekly_exhaustion(
    response: &AccountQuotaRefreshResponse,
    now_ms: u64,
) -> Option<&QuotaWindow> {
    if !matches!(response.quota, AccountQuotaOutcome::Updated { .. }) {
        return None;
    }
    fresh_weekly_reset_window(&response.account.account.quota, now_ms)
        .filter(|w| is_weekly_exhausted(w))
}

fn weekly_exhaustion_fingerprint(
    response: &AccountQuotaRefreshResponse,
    now_ms: u64,
) -> Option<String> {
    let window = fresh_weekly_exhaustion(response, now_ms)?;
    window
        .exhaustion_transition_fingerprint
        .clone()
        .or_else(|| {
            response
                .quota
                .exhaustion_transitions()
                .iter()
                .find(|transition| transition.window_kind == QuotaWindowKind::Secondary)
                .map(|transition| transition.fingerprint.clone())
        })
        .or_else(|| {
            window
                .exhaustion_transition()
                .map(|event| event.fingerprint)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_pool::refresh::tests::{account, cleanup, state};
    use zenith_relay_core::automations::{
        AccountSelector, WakeExecutionPolicy, WakeModelPolicy, WakeTask, WakeTrigger,
    };

    #[tokio::test]
    async fn countdown_recovers_one_cycle_for_the_selected_member_not_its_reader() {
        use crate::local_pool::{
            accounts::pool_resources::tests::native_facts, models::AccountRouteGroup,
        };
        use zenith_relay_core::providers::chatgpt::OAuthClientKind;

        let state = state();
        let observed_at_ms = current_time_ms() - 10_000;
        let mut member = account();
        member.account.in_pool = true;
        member.oauth_client_kind = Some(OAuthClientKind::Siwc);
        member.account.last_used_at_ms = Some(observed_at_ms - 60_000);
        let member_id = member.account.id.clone();
        let mut reader = account();
        reader.oauth_client_kind = Some(OAuthClientKind::ExcelBps);
        let reader_id = reader.account.id.clone();
        reader.account.quota.primary = Some(QuotaWindow {
            kind: QuotaWindowKind::Primary,
            provider_cycle_id: None,
            window_start_ms: Some(observed_at_ms - 18_000_000),
            available_basis_points: Some(10_000),
            explicitly_full: Some(true),
            reset_at_ms: Some(observed_at_ms),
            window_minutes: Some(300),
            observed_at_ms,
            full_transition_fingerprint: Some("full-before-automation".into()),
            exhaustion_transition_fingerprint: None,
        });
        let mut alternate = account();
        alternate.oauth_client_kind = Some(OAuthClientKind::Codex);
        alternate.account.quota = reader.account.quota.clone();
        let alternate_id = alternate.account.id.clone();
        let mut credentials = native_facts(&[member.clone(), reader.clone(), alternate.clone()]);
        for record in [&member, &reader] {
            credentials
                .get_mut(&record.account.id)
                .unwrap()
                .as_mut()
                .unwrap()
                .oauth_client_kind = record.oauth_client_kind.unwrap();
        }
        {
            let mut store = state.store().unwrap();
            store.upsert_account(member).unwrap();
            store.upsert_account(reader.clone()).unwrap();
            store.upsert_account(alternate.clone()).unwrap();
            let mut gateway = store.gateway().clone();
            gateway.account_routes.push(AccountRouteGroup {
                account_ids: vec![member_id.clone(), reader_id.clone(), alternate_id],
                selected_account_id: member_id.clone(),
                notes_account_id: None,
            });
            store.replace_gateway(gateway).unwrap();
        }
        let mut records = state.store().unwrap().automations().clone();
        records.tasks.push(WakeTask {
            id: "wake_recovery".into(),
            enabled: true,
            account_selector: AccountSelector::AccountIds([member_id.clone()].into()),
            window_kinds: [QuotaWindowKind::Primary].into(),
            model_policy: WakeModelPolicy::Explicit("gpt-test".into()),
            trigger: WakeTrigger::QuotaFull,
            weekly_reset_remaining_basis_points: None,
            fallback_schedule: None,
            execution_policy: WakeExecutionPolicy::Automatic,
            jitter_seconds: 0,
            max_attempts_per_cycle: 1,
            created_at_ms: 1,
            updated_at_ms: 1,
        });
        state.store().unwrap().replace_automations(records).unwrap();
        let response = AccountQuotaRefreshResponse {
            account: reader,
            quota: AccountQuotaOutcome::Updated {
                transitions: Vec::new(),
                exhaustion_transitions: Vec::new(),
            },
        };

        let evaluate = |response: &AccountQuotaRefreshResponse| {
            evaluate_wake_observation(&state, response, |_, _| Ok(credentials.clone())).unwrap();
        };
        evaluate(&AccountQuotaRefreshResponse {
            account: alternate,
            quota: response.quota.clone(),
        });
        assert!(state.next_automatic_wake_due().unwrap().is_none());
        evaluate(&response);
        assert!(state.next_automatic_wake_due().unwrap().is_some());
        evaluate(&response);
        let permits = state
            .claim_due_automatic_wakes(current_time_ms(), 10)
            .unwrap();
        assert_eq!(permits.len(), 1);
        assert_eq!(permits[0].request.account_id, member_id);
        assert_eq!(
            permits[0].verification.reader_id(&permits[0].account_id),
            reader_id
        );
        assert!(!response.account.account.in_pool);

        // A successful minimal response can still leave rounded quota at 100%.
        let mut verified = response.clone();
        let window = verified.account.account.quota.primary.as_mut().unwrap();
        window.observed_at_ms = current_time_ms();
        window.window_start_ms = Some(window.observed_at_ms - 5_000);
        window.reset_at_ms = Some(window.observed_at_ms + 18_000_000 - 5_000);
        {
            let mut store = state.store().unwrap();
            let mut member = store.account(&member_id).unwrap().clone();
            member.account.last_used_at_ms = window.window_start_ms;
            store.upsert_account(member).unwrap();
            store.upsert_account(verified.account.clone()).unwrap();
        }
        evaluate(&verified);
        assert!(state.is_wake_permit_active(&permits[0]).unwrap());
        state
            .complete_wake(
                permits.into_iter().next().unwrap(),
                zenith_relay_core::automations::WakeCompletion {
                    outcome: zenith_relay_core::automations::WakeCompletionOutcome::Confirmed,
                    completed_at_ms: current_time_ms(),
                    latency_ms: None,
                    input_tokens: None,
                    output_tokens: None,
                    error_code: None,
                },
            )
            .unwrap();
        evaluate(&verified);
        assert!(state.next_automatic_wake_due().unwrap().is_none());
        cleanup(state).await;
    }

    #[test]
    fn countdown_recovery_preserves_cycle_identity_and_requires_successful_full_quota() {
        let mut response = AccountQuotaRefreshResponse {
            account: account(),
            quota: AccountQuotaOutcome::Updated {
                transitions: Vec::new(),
                exhaustion_transitions: Vec::new(),
            },
        };
        response.account.account.quota.primary = Some(QuotaWindow {
            kind: QuotaWindowKind::Primary,
            provider_cycle_id: None,
            window_start_ms: Some(100),
            available_basis_points: Some(10_000),
            explicitly_full: Some(true),
            reset_at_ms: Some(18_000_100),
            window_minutes: Some(300),
            observed_at_ms: 200,
            full_transition_fingerprint: Some("stable-cycle".into()),
            exhaustion_transition_fingerprint: None,
        });
        let candidate = primary_full_transition(&response, 200).unwrap();
        assert_eq!(candidate.fingerprint, "stable-cycle");
        assert_eq!(candidate.transitioned_at_ms, 100);

        response.quota = AccountQuotaOutcome::Updated {
            transitions: vec![QuotaTransition {
                window_kind: QuotaWindowKind::Primary,
                fingerprint: "stable-cycle".into(),
                transitioned_at_ms: 200,
            }],
            exhaustion_transitions: Vec::new(),
        };
        assert_eq!(
            primary_full_transition(&response, 200)
                .unwrap()
                .transitioned_at_ms,
            200
        );
        assert!(
            primary_full_transition(
                &response,
                201 + zenith_relay_core::scheduler::QUOTA_STALE_AFTER_MS,
            )
            .is_none()
        );
        response.quota = AccountQuotaOutcome::Failed {
            code: "quota_transport".into(),
            retryable: true,
        };
        assert!(primary_full_transition(&response, 200).is_none());
        response.quota = AccountQuotaOutcome::Skipped;
        assert!(primary_full_transition(&response, 200).is_none());
        response.quota = AccountQuotaOutcome::Updated {
            transitions: Vec::new(),
            exhaustion_transitions: Vec::new(),
        };
        let window = response.account.account.quota.primary.as_mut().unwrap();
        window.available_basis_points = Some(9_000);
        window.explicitly_full = Some(false);
        assert!(primary_full_transition(&response, 200).is_none());
    }

    #[test]
    fn weekly_exhaustion_recovers_a_missed_secondary_transition() {
        let mut account = account();
        account.account.quota.reset_credits_available = None;
        account.account.quota.secondary = Some(QuotaWindow {
            kind: QuotaWindowKind::Secondary,
            provider_cycle_id: Some("weekly-cycle".into()),
            window_start_ms: Some(1_000),
            available_basis_points: Some(0),
            explicitly_full: Some(false),
            reset_at_ms: Some(3_601_000),
            window_minutes: Some(10_080),
            observed_at_ms: 1_000,
            full_transition_fingerprint: None,
            exhaustion_transition_fingerprint: Some("weekly-fingerprint".into()),
        });
        let mut response = AccountQuotaRefreshResponse {
            account,
            quota: AccountQuotaOutcome::Updated {
                transitions: Vec::new(),
                exhaustion_transitions: Vec::new(),
            },
        };

        assert_eq!(
            weekly_exhaustion_fingerprint(&response, 1_000).as_deref(),
            Some("weekly-fingerprint")
        );
        response.quota = AccountQuotaOutcome::Skipped;
        assert!(weekly_exhaustion_fingerprint(&response, 1_000).is_none());
    }

    #[test]
    fn weekly_exhaustion_uses_the_provider_edge_if_no_fingerprint_was_saved() {
        let mut response = AccountQuotaRefreshResponse {
            account: account(),
            quota: AccountQuotaOutcome::Updated {
                transitions: vec![],
                exhaustion_transitions: vec![QuotaTransition {
                    window_kind: QuotaWindowKind::Secondary,
                    fingerprint: "provider-fingerprint".into(),
                    transitioned_at_ms: 200,
                }],
            },
        };
        response.account.account.quota.secondary = Some(QuotaWindow {
            kind: QuotaWindowKind::Secondary,
            provider_cycle_id: None,
            window_start_ms: None,
            available_basis_points: Some(0),
            explicitly_full: Some(false),
            reset_at_ms: Some(60_300),
            window_minutes: Some(10_080),
            observed_at_ms: 300,
            full_transition_fingerprint: None,
            exhaustion_transition_fingerprint: None,
        });

        assert_eq!(
            weekly_exhaustion_fingerprint(&response, 300).as_deref(),
            Some("provider-fingerprint")
        );
    }
}
